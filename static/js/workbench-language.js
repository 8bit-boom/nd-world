// "Answer in": the language of what the AI writes in this project (language.rs decides; this only picks the value). Also the choice for one message, the
// chip by Send, and the same list for the Entities tab. Values: "auto", a language code, or "other:<name>".
(function (root) {
  "use strict";
  const FIRST = ["en", "ru", "de", "es", "fr", "ja", "zh"];
  const OTHER = "other:";
  const t = (s, v) => {
    let out = root.ndI18n ? root.ndI18n.t(s) : s;
    Object.keys(v || {}).forEach((k) => { out = out.split("{" + k + "}").join(v[k]); });
    return out;
  };
  // [code, own name], the interface languages first
  function languages() {
    const all = root.ndI18n && root.ndI18n.languageList ? root.ndI18n.languageList() : [["en", "English"], ["ru", "Русский"]];
    const rank = (c) => { const i = FIRST.indexOf(c); return i < 0 ? FIRST.length : i; };
    return all.slice().sort((a, b) => rank(a[0]) - rank(b[0]));
  }
  const typed = (s) => String(s || "").replace(/\s+/g, " ").trim();
  const validName = (s) => s !== "" && [...s].length <= 40 && /^[\p{L} -]+$/u.test(s);
  function nameOf(value) {
    if (!value || value === "auto") return "";
    if (value.indexOf(OTHER) === 0) return value.slice(OTHER.length);
    const found = languages().find((l) => l[0] === value);
    return found ? found[1] : value;
  }
  function autoLabel() {
    const page = root.ndI18n ? root.ndI18n.lang : "en";
    return page !== "en" ? t("Automatic ({lang})", { lang: nameOf(page) }) : t("Automatic (your message)");
  }

  // Fill `select` and keep the "Other" box beside it. `first` is the label of the leading option (value `empty`); `onChange(value)` fires for a usable value.
  function control(select, opts) {
    const empty = opts.empty == null ? "auto" : opts.empty;
    const add = (value, label, own) => {
      const o = root.document.createElement("option");
      o.value = value; o.textContent = label;
      if (own) o.setAttribute("data-i18n-skip", "");
      select.appendChild(o);
    };
    select.textContent = "";
    const leading = () => (opts.first ? t(opts.first) : autoLabel());
    add(empty, leading(), false);
    languages().forEach(([c, n]) => add(c, n, true));
    add(OTHER, t("Other…"), false);
    // the page's dictionary may arrive after the list was made
    const relabel = () => { const o = select.options[0]; if (o && o.textContent !== leading()) o.textContent = leading(); };
    select.addEventListener("focus", relabel);
    select.addEventListener("pointerdown", relabel);
    root.setTimeout(relabel, 1500);
    const box = root.document.createElement("input");
    box.type = "text"; box.maxLength = 40; box.className = "wb-input wb-lang-other"; box.hidden = true;
    box.placeholder = t("Language name (not checked)");
    box.setAttribute("aria-label", t("Language name (not checked)"));
    box.title = t("A language typed here is not checked after writing.");
    (opts.after || select).insertAdjacentElement("afterend", box);
    let value = empty;
    const set = (v) => {
      value = v || empty;
      const other = value.indexOf(OTHER) === 0;
      select.value = other ? OTHER : value;
      box.hidden = !other;
      box.value = other ? value.slice(OTHER.length) : "";
    };
    select.addEventListener("change", () => {
      if (select.value === OTHER) { box.hidden = false; box.focus(); return; }
      set(select.value);
      opts.onChange(value);
    });
    box.addEventListener("change", () => {
      const name = typed(box.value);
      if (!validName(name)) { box.setAttribute("aria-invalid", "true"); return; }
      box.removeAttribute("aria-invalid");
      set(OTHER + name);
      opts.onChange(value);
    });
    set(empty);
    return { set, value: () => value };
  }

  // ── the composer ──
  let project = null, once = null, onSave = null;
  function chip() {
    const el = root.document.getElementById("wb-lang-chip");
    if (!el || !project) return;
    const value = (once && once.value()) || project.value();
    el.hidden = !value || value === "auto";
    if (el.hidden) return;
    el.textContent = value.indexOf(OTHER) === 0 ? [...nameOf(value)].slice(0, 3).join("").toUpperCase() : value.slice(0, 2).toUpperCase();
    el.title = t("Answers in {lang}", { lang: nameOf(value) });
    el.setAttribute("aria-label", el.title);
  }
  const announce = (value) => root.dispatchEvent(new root.CustomEvent("nd-wb-language", { detail: value }));
  function init(save) {
    const doc = root.document;
    onSave = save;
    const kept = doc.getElementById("wb-lang"), one = doc.getElementById("wb-lang-once"), el = doc.getElementById("wb-lang-chip");
    if (!kept || !one || project) return;
    project = control(kept, { onChange: (v) => { chip(); announce(v); onSave(v); } });
    once = control(one, { empty: "", first: "As above", onChange: chip });
    if (el) el.onclick = () => {
      const set = doc.getElementById("wb-set-btn");
      if (set && set.getClientRects().length && set.getAttribute("aria-expanded") !== "true") set.click();
      kept.focus();
    };
    chip();
  }

  root.ndWbLanguage = {
    control, nameOf, init,
    // the project's saved choice, as the server has it
    load(value) { if (project) { project.set(value || "auto"); chip(); } },
    // the choice for one message ("" = none), and putting it back once that message is sent
    once: () => (once ? once.value() : ""),
    spent() { if (once) { once.set(""); chip(); } },
  };
})(typeof window !== "undefined" ? window : globalThis);
