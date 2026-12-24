"use strict";
// The theme editor on the theme page (docs/WORLD_THEMES_PLAN.md TH-25). The theme file is the only state: every control reads and writes one setting of it
// (theme-editor-core.js), the JSON tab shows the same file, and 600 ms after the last change it is saved as this person's draft, which the preview beside it
// shows. Players see nothing until Apply. Words are English here; static/js/nd-i18n.js shows them in the page's language from static/i18n.
(function () {
  const C = window.ndThemeEditorCore;
  const host = document.getElementById("theme-editor");
  if (!host || !C) return;
  const world = host.dataset.world;
  const SAVE_AFTER_MS = 600;
  const COLOURS = [["accent", "Accent colour"], ["bg", "Page background"], ["bg2", "Panels"], ["bg3", "Fields"], ["border", "Lines"], ["text", "Text"], ["text_dim", "Quiet text"],
    ["neon2", "Second colour"], ["neon3", "Third colour"], ["yellow", "Highlight"], ["hero_glow_color", "Glow of the hero"]];
  const TABS = [["start", "Start"], ["hero", "Hero"], ["background", "Background"], ["atmosphere", "Atmosphere"], ["shape", "Shape and frames"], ["fonts", "Fonts"], ["moods", "Moods"], ["json", "JSON"]];

  let doc = {}, choices = null, files = {}, tab = "start", saves = 0, timer = null, inflight = null, dirty = false, fontRights = false;
  // `base`: the live look this page was loaded with. `refused`: the server would not take what is on the page, so the draft is older than it
  let base = "", refused = false;
  const hist = C.history(100);
  const ui = { picker: null, area: "card", seed: "#c43a2e", base: "dark", feel: "", seeds: [], moodName: "" };

  // ---- building blocks ----

  function el(tag, attrs, ...kids) {
    const e = document.createElement(tag);
    for (const [k, v] of Object.entries(attrs || {})) {
      if (v === undefined || v === null || v === false) continue;
      if (k.startsWith("on")) e.addEventListener(k.slice(2), v);
      else if (k === "value") e.value = v;
      else if (k === "checked") e.checked = !!v;
      else if (k === "style") e.style.cssText = v;
      else e.setAttribute(k, v === true ? "" : v);
    }
    for (const kid of kids.flat(Infinity)) if (kid !== null && kid !== undefined && kid !== false) e.append(kid);
    return e;
  }
  const words = (s) => String(s).replace(/_/g, " ");
  const own = (tag, attrs, ...kids) => el(tag, Object.assign({ "data-i18n-skip": true }, attrs), ...kids);
  const get = (path) => C.read(doc, path);
  const key = (path) => path.join(".");

  function change(next, coalesce, redraw) {
    if (JSON.stringify(next) === JSON.stringify(doc)) return;
    hist.record(doc, coalesce, Date.now());
    doc = next;
    schedule();
    if (redraw !== false) render(); else marks();
  }
  // only a dragged control (no redraw) folds its steps into one for undo
  const set = (path, value, redraw) => change(C.write(doc, path, value), redraw === false ? key(path) : null, redraw);

  const row = (label, ...kids) => el("div", { class: "te-row" }, el("span", { class: "te-label" }, label), el("span", { class: "te-field" }, kids));
  const group = (title, ...kids) => el("fieldset", { class: "te-group" }, el("legend", {}, title), kids);
  const hint = (text) => el("p", { class: "te-hint" }, text);
  const button = (label, onclick, attrs) => el("button", Object.assign({ type: "button", class: "te-btn", onclick }, attrs), label);
  const reset = (path, label) => (get(path) === undefined ? null : button("✕", () => set(path, undefined), { class: "te-btn te-reset", "data-k": key(path) + ".reset", "aria-label": "Use the default", title: "Use the default", "data-for": label }));

  function colour(label, path, shown) {
    const value = get(path);
    const input = el("input", { type: "color", "data-k": key(path), "aria-label": label, value: C.hex6(value) || C.hex6(shown) || "#808080", class: value === undefined ? "te-unset" : "",
      oninput: (e) => set(path, e.target.value, false), onchange: () => render() });
    return row(label, input, value === undefined ? el("span", { class: "te-hint" }, "default") : own("code", {}, String(value).slice(0, 24)), reset(path, label));
  }

  function number(label, path, min, max, step, def) {
    const value = get(path);
    const shown = value === undefined ? def : value;
    const box = el("input", { type: "number", "data-k": key(path), "aria-label": label, min, max, step, value: shown, class: "te-num",
      onchange: (e) => { const v = e.target.value === "" ? undefined : Number(e.target.value); set(path, v); } });
    const slider = el("input", { type: "range", "data-k": key(path) + ".range", "aria-label": label, min, max, step, value: shown,
      oninput: (e) => { box.value = e.target.value; set(path, Number(e.target.value), false); }, onchange: () => render() });
    return row(label, slider, box, reset(path, label));
  }

  function select(label, path, options, def) {
    const value = get(path);
    const node = el("select", { "data-k": key(path), "aria-label": label, onchange: (e) => set(path, e.target.value === "" ? undefined : e.target.value) },
      options.map(([v, text]) => el("option", { value: v }, text)));
    node.value = value === undefined ? (def === undefined ? "" : def) : String(value);
    return row(label, node);
  }

  function check(label, path, onValue) {
    return el("label", { class: "te-check" }, el("input", { type: "checkbox", "data-k": key(path), checked: !!get(path), onchange: (e) => set(path, e.target.checked ? (onValue === undefined ? true : onValue) : undefined) }), el("span", {}, label));
  }

  // Choices shown as pictures. `options`: {v, label, pic, caption}; v === undefined is "none / default".
  function pictures(label, k, current, options, pick) {
    return el("div", { class: "te-choices", role: "group", "aria-label": label }, options.map((o) =>
      el("button", { type: "button", class: "te-choice" + (o.caption ? " te-choice--captioned" : ""), "data-k": k + "=" + (o.v === undefined ? "" : o.v), "aria-pressed": String(current === o.v), "aria-label": o.label, title: o.label, onclick: () => pick(o.v) },
        o.pic || el("span", { class: "te-pic te-pic--none", "aria-hidden": "true" }, "∅"), o.caption ? el("span", { class: "te-cap" }, o.label) : null)));
  }
  const picked = (path, options, label) => pictures(label, key(path), get(path), options, (v) => set(path, v));

  const imgPic = (src) => el("span", { class: "te-pic", "aria-hidden": "true" }, el("img", { src, alt: "", loading: "lazy" }));
  const maskPic = (url, color) => el("span", { class: "te-pic", "aria-hidden": "true" }, el("i", { style: `background:${color || "#e8e8f0"};-webkit-mask:url("${url}") center/contain;mask:url("${url}") center/contain` }));
  const cssPic = (style, text) => el("span", { class: "te-pic", "aria-hidden": "true" }, el("i", { style }, text || ""));
  const tilePic = (url) => el("span", { class: "te-pic", "aria-hidden": "true" }, el("i", { style: `background:#e8e8f0;-webkit-mask:url("${url}") 0 0/96px;mask:url("${url}") 0 0/96px` }));

  // ---- files ----

  const assetNames = () => Array.from(new Set(Object.keys(files).concat(Object.keys(doc.assets || {}))));
  function assetType(name) { return ((doc.assets || {})[name] || files[name] || {}).type; }
  function assetUrl(name) {
    const a = (doc.assets || {})[name];
    if (a && a.svg) return "data:image/svg+xml;charset=utf-8," + encodeURIComponent(a.svg);
    if (a && a.data) return "data:application/octet-stream;base64," + a.data;
    return (files[name] || {}).url || "";
  }
  const drawings = () => assetNames().filter((n) => assetType(n) === "svg" || assetType(n) === "image");
  const themeFonts = () => assetNames().filter((n) => assetType(n) === "font");

  // a picture this browser reads, drawn at most `side` px wide or high
  async function drawn(blob, side) {
    const bitmap = await createImageBitmap(blob);
    const scale = Math.min(1, side / Math.max(bitmap.width, bitmap.height));
    const canvas = document.createElement("canvas");
    canvas.width = Math.max(1, Math.round(bitmap.width * scale));
    canvas.height = Math.max(1, Math.round(bitmap.height * scale));
    canvas.getContext("2d").drawImage(bitmap, 0, 0, canvas.width, canvas.height);
    return canvas;
  }

  const base64 = (buf) => { let s = ""; const b = new Uint8Array(buf); for (let i = 0; i < b.length; i += 32768) s += String.fromCharCode.apply(null, b.subarray(i, i + 32768)); return btoa(s); };
  async function assetOf(blob, fileName) {
    const ext = (fileName.split(".").pop() || "").toLowerCase();
    if (ext === "svg" || blob.type === "image/svg+xml") return { type: "svg", svg: await blob.text() };
    const type = ["woff2", "ttf", "otf"].includes(ext) ? "font" : "image";
    // the app keeps uploads as AVIF, which a theme cannot hold: the browser turns such a picture into WebP
    if (type === "image" && !["png", "jpg", "jpeg", "webp", "gif"].includes(ext)) blob = await new Promise(async (done) => (await drawn(blob, 2560)).toBlob(done, "image/webp", 0.9));
    return { type, data: base64(await blob.arrayBuffer()) };
  }
  async function addFile(blob, fileName, use) {
    if (blob.size > 8 * 1024 * 1024) return say("That file is larger than 8 MB.", true);
    let asset;
    try { asset = await assetOf(blob, fileName); } catch (e) { return say("That picture could not be read.", true); }
    const name = C.assetName(fileName, assetNames());
    const before = doc;
    let next = C.write(doc, ["assets", name], asset);
    next = use(next, name);
    change(next === before ? before : next);
  }

  function uploadButton(k, label, accept, use) {
    const input = el("input", { type: "file", accept, class: "te-file", "data-k": k, "aria-label": label,
      onchange: (e) => { const f = e.target.files[0]; if (f) addFile(f, f.name, use); } });
    return el("label", { class: "te-btn te-upload" }, el("span", {}, label), input);
  }

  // The drawings one can choose: built-in ones, the theme's own files, an upload, or a picture of the world's gallery (copied into the theme).
  // `use(doc, {builtin} | {asset})` puts the choice into the document.
  function drawingPicker(k, builtins, folder, mask, use) {
    const done = (d) => { ui.picker = null; return d; };
    const pick = (src) => change(done(use(doc, src)));
    const items = [];
    for (const b of builtins) {
      const url = `/static/theme/${folder}/${b}.svg`;
      items.push(el("button", { type: "button", class: "te-choice", "data-k": k + "=builtin:" + b, "aria-label": words(b), title: words(b), onclick: () => pick({ builtin: b }) }, mask ? maskPic(url) : imgPic(url)));
    }
    for (const name of drawings()) {
      items.push(el("button", { type: "button", class: "te-choice te-choice--captioned", "data-k": k + "=asset:" + name, "data-i18n-skip": true, title: name, onclick: () => pick({ asset: name }) }, imgPic(assetUrl(name)), el("span", { class: "te-cap" }, name)));
    }
    const added = (d, name) => done(use(d, { asset: name }));
    return el("div", { class: "te-picker" }, el("div", { class: "te-choices" }, items),
      el("div", { class: "te-actions" }, uploadButton(k + ".upload", "Upload a file", ".svg,.png,.jpg,.jpeg,.webp,.gif,image/*", added), galleryButton(k, added)));
  }

  function galleryButton(k, use) {
    if (!choices.pictures.length) return null;
    const open = ui.picker === "gallery:" + k;
    const toggle = button("From the world's gallery", () => { ui.picker = open ? ui.picker && null : "gallery:" + k; render(); }, { "data-k": k + ".gallery", "aria-expanded": String(open) });
    if (!open) return toggle;
    return el("div", { class: "te-gallery" }, toggle, el("div", { class: "te-choices" }, choices.pictures.map((url, i) =>
      el("button", { type: "button", class: "te-choice", "data-k": k + ".pic" + i, "data-i18n-skip": true, title: url.split("/").pop(), "aria-label": url.split("/").pop(), onclick: async () => {
        const r = await fetch(url, { credentials: "same-origin" });
        if (!r.ok) return say("That picture could not be read.", true);
        ui.picker = null;
        addFile(await r.blob(), url.split("/").pop(), use);
      } }, imgPic(url)))));
  }

  function srcPic(src, folder, mask) {
    if (!src) return null;
    if (src.asset) return imgPic(assetUrl(src.asset));
    const url = `/static/theme/${folder}/${src.builtin}.svg`;
    return mask ? maskPic(url) : imgPic(url);
  }

  // A slot that holds one drawing: what is there, "change", and "none".
  function slot(label, path, builtins, folder, mask) {
    const k = key(path), src = get(path), open = ui.picker === k || (ui.picker || "") === "gallery:" + k;
    const shown = src && typeof src === "object" ? srcPic(src, folder, mask) : el("span", { class: "te-pic te-pic--none", "aria-hidden": "true" }, "∅");
    return el("div", { class: "te-slot" }, el("div", { class: "te-slot-head" }, el("span", { class: "te-label" }, label), shown,
      button("Choose", () => { ui.picker = open ? null : k; render(); }, { "data-k": k + ".choose", "aria-expanded": String(open) }),
      src ? button("Remove", () => set(path, undefined), { "data-k": k + ".remove" }) : null),
      open ? drawingPicker(k, builtins, folder, mask, (d, s) => C.write(d, path, Object.assign({}, typeof src === "object" ? src : {}, { asset: undefined, builtin: undefined }, s))) : null);
  }

  // ---- animations ----

  function animation(label, path) {
    const a = get(path);
    const names = [["", "Still"]].concat(Object.keys(choices.animations).map((n) => [n, n]));
    const node = el("select", { "data-k": key(path), "aria-label": label, onchange: (e) => set(path, e.target.value ? Object.assign({}, a, { name: e.target.value, seconds: choices.animations[e.target.value][0] }) : undefined) },
      names.map(([v, t]) => el("option", { value: v }, t)));
    node.value = a ? a.name : "";
    if (!a) return row(label, node);
    const [def, lo, hi] = choices.animations[a.name] || [10, 1, 600];
    return el("div", { class: "te-anim" }, row(label, node),
      number("Seconds", path.concat("seconds"), lo, hi, 1, def),
      a.name === "rotate" || a.name === "tick" || a.name === "orbit" ? select("Direction", path.concat("direction"), [["normal", "clockwise"], ["reverse", "the other way"]], "normal") : null,
      a.name === "sway" ? number("Degrees", path.concat("degrees"), 1, 15, 1, 8) : null,
      a.name === "tick" ? number("Steps of a turn", path.concat("steps"), 12, 60, 1, 12) : null,
      a.name === "fade" ? [number("From", path.concat("from"), 0, 1, 0.05, 0.2), number("To", path.concat("to"), 0, 1, 0.05, 1)] : null);
  }

  // ---- sections ----

  const titlePics = () => {
    const look = { plain: "color:#e8c060", glow: "color:#e8c060;text-shadow:0 0 6px #e8c060", gradient: "background:linear-gradient(#fff0ac,#c0501e);-webkit-background-clip:text;background-clip:text;color:transparent",
      outline: "color:transparent;-webkit-text-stroke:1px #e8c060", engraved: "color:#8a6a20;text-shadow:0 1px 0 #fff0ac,0 -1px 0 #000", embossed: "color:#e8c060;text-shadow:0 2px 0 #5a3a08,0 3px 3px #000", neon: "color:#fff;text-shadow:0 0 3px #ff4fa0,0 0 8px #ff4fa0" };
    return choices.title_styles.map((s) => ({ v: s, label: s, pic: cssPic(look[s] + ";font:700 1.3rem/1.9 Georgia,serif", "Aa"), caption: true }));
  };

  function titleControls(base, more) {
    const path = base.concat("title");
    const colors = get(path.concat("colors")) || [];
    return group("Title",
      picked(path.concat("style"), [{ v: undefined, label: "default", caption: true }].concat(titlePics()), "Title style"),
      Array.from({ length: Math.min(3, colors.length + 1) }, (_, i) => colour(["First colour", "Second colour", "Third colour"][i], path.concat("colors", i), doc.accent)),
      number("Glow", path.concat("glow"), 0, 1, 0.05, 0.5),
      select("Letters", path.concat("case"), [["", "as written"], ["upper", "capitals"], ["small-caps", "small capitals"], ["none", "no change"]]),
      number("Weight", path.concat("weight"), 300, 900, 100, 700),
      number("Size", path.concat("size"), 0.6, 1.6, 0.05, 1),
      more ? [picked(path.concat("align"), ["left", "center", "right"].map((a) => ({ v: a, label: a, pic: cssPic(`text-align:${a};font-size:.6rem;width:100%`, "━━\n━━━━"), caption: true })).concat({ v: undefined, label: "default", caption: true }), "Alignment"),
        picked(path.concat("place"), ["top", "middle", "bottom"].map((p) => ({ v: p, label: p, pic: cssPic(`align-self:${p === "top" ? "flex-start" : p === "bottom" ? "flex-end" : "center"};width:70%;height:6px;background:#e8e8f0`), caption: true })).concat({ v: undefined, label: "default", caption: true }), "Height in the hero")] : null);
  }

  const PLACE_PICS = [["above", "top:4px;left:13px", "bottom:6px;left:6px;width:28px"], ["around_title", "top:4px;left:4px;width:28px;height:28px", "top:17px;left:10px;width:20px"],
    ["behind", "top:4px;left:4px;width:28px;height:28px;opacity:.4", "top:17px;left:6px;width:28px"], ["left", "top:12px;left:2px", "top:17px;left:20px;width:18px"], ["right", "top:12px;right:2px", "top:17px;left:2px;width:18px"]];
  const placePic = (dot, line) => el("span", { class: "te-pic te-diagram", "aria-hidden": "true" }, el("i", { style: "position:absolute;width:14px;height:14px;border-radius:50%;border:2px solid #e8c060;box-sizing:border-box;" + dot }), el("i", { style: "position:absolute;height:3px;background:#e8e8f0;" + line }));

  function newLayer(d, src) {
    const layers = C.read(d, ["hero", "emblem", "layers"]) || [];
    return C.write(d, ["hero", "emblem", "layers", layers.length], src);
  }

  function layerCard(i, count) {
    const path = ["hero", "emblem", "layers", i];
    const l = get(path) || {};
    const k = key(path);
    const open = ui.picker === k || ui.picker === "gallery:" + k;
    return el("div", { class: "te-card", "data-layer": i },
      el("div", { class: "te-slot-head" }, el("span", { class: "te-label" }, el("span", {}, "Layer"), " ", own("span", {}, String(i + 1))), srcPic(l.frames ? { asset: l.frames[0] } : l, "emblems", false), l.frames ? el("span", {}, "Changing pictures") : null,
        button("↑", () => change(C.move(doc, ["hero", "emblem", "layers"], i, -1)), { "data-k": k + ".up", "aria-label": "Move up", disabled: i === 0 }),
        button("↓", () => change(C.move(doc, ["hero", "emblem", "layers"], i, 1)), { "data-k": k + ".down", "aria-label": "Move down", disabled: i === count - 1 }),
        button("Choose", () => { ui.picker = open ? null : k; render(); }, { "data-k": k + ".choose", "aria-expanded": String(open) }),
        button("Remove", () => set(count === 1 ? ["hero", "emblem"] : path, undefined), { "data-k": k + ".remove" })),
      open ? drawingPicker(k, choices.emblems, "emblems", false, (d, s) => C.write(d, path, Object.assign({}, l, { asset: undefined, builtin: undefined, frames: undefined, seconds: undefined }, s))) : null,
      el("details", { "data-open": k + ".more", open: !!ui[k + ".more"], ontoggle: (e) => { ui[k + ".more"] = e.target.open; } }, el("summary", { "data-k": k + ".more" }, "Size, place and colour"),
        number("Visibility", path.concat("opacity"), 0, 1, 0.05, 1), number("Size", path.concat("scale"), 0.1, 1.5, 0.05, 1),
        number("Sideways", path.concat("x"), -50, 50, 1, 0), number("Up and down", path.concat("y"), -50, 50, 1, 0),
        number("Start angle", path.concat("turn"), 0, 360, 5, 0), number("Start after (seconds)", path.concat("delay"), 0, 600, 1, 0),
        colour("Tint", path.concat("tint"), doc.accent),
        select("Blending", path.concat("blend"), choices.blends.map((b) => [b, b]), "normal")),
      animation("Motion", path.concat("animate", 0)),
      get(path.concat("animate", 0)) ? animation("Second motion", path.concat("animate", 1)) : null);
  }

  function heroSection() {
    const e = get(["hero", "emblem"]);
    const layers = get(["hero", "emblem", "layers"]) || [];
    const lim = choices.limits;
    const adding = ui.picker === "new-layer" || ui.picker === "gallery:new-layer";
    const out = [group("Emblem",
      layers.map((_, i) => layerCard(i, layers.length)),
      layers.length < lim.layers ? button("+ Add a drawing", () => { ui.picker = adding ? null : "new-layer"; render(); }, { "data-k": "add-layer", "aria-expanded": String(adding) }) : null,
      adding ? drawingPicker("new-layer", choices.emblems, "emblems", false, newLayer) : null,
      e ? [picked(["hero", "emblem", "place"], PLACE_PICS.map(([v, a, b]) => ({ v, label: words(v), pic: placePic(a, b), caption: true })), "Where the emblem sits"),
        number("Size on a desktop", ["hero", "emblem", "size"], lim.size[0], lim.size[1], 1, 240),
        number("Size on a phone", ["hero", "emblem", "size_phone"], lim.size_phone[0], lim.size_phone[1], 1, 170),
        check("Glow around it", ["hero", "emblem", "glow"], { color: C.hex6(doc.accent) || "#e8b84a" }),
        get(["hero", "emblem", "glow"]) ? [colour("Glow colour", ["hero", "emblem", "glow", "color"], doc.accent), number("Glow size", ["hero", "emblem", "glow", "size"], 1, 2, 0.05, 1.3),
          number("Glow strength", ["hero", "emblem", "glow", "strength"], 0, 1, 0.05, 0.5), animation("Glow motion", ["hero", "emblem", "glow", "animate"])] : null] : null),
      group("Hero size", number("Lowest height", ["hero", "min_height"], 0, lim.min_height, 5, 0), check("Full width of the window", ["hero", "wide"]),
        select("Ball without an emblem", ["hero_graphic"], [["", "default"], ["moon", "moon"], ["circle", "circle"], ["none", "none"]])),
      titleControls(["hero"], true),
      group("Subtitle", colour("Colour", ["hero", "subtitle", "color"], doc.text_dim), select("Style", ["hero", "subtitle", "style"], [["", "default"], ["plain", "plain"], ["italic", "italic"], ["spaced", "spaced"]])),
      group("Divider under the title", pictures("Divider", "hero.divider", (get(["hero", "divider"]) || {}).builtin,
        [{ v: undefined, label: "none" }].concat(choices.dividers.map((d) => ({ v: d, label: d, pic: maskPic(`/static/theme/dividers/${d}.svg`) }))),
        (v) => set(["hero", "divider"], v ? { builtin: v } : undefined)))];
    return out;
  }

  const gradientCss = (g) => {
    const stops = (g.stops || []).map((s) => (typeof s === "string" ? s : C.hex6(s.color) || "#000")).join(",") || "#000,#fff";
    return g.type === "radial" ? `radial-gradient(${stops})` : g.type === "conic" ? `conic-gradient(${stops})` : `linear-gradient(${g.angle === undefined ? 180 : g.angle}deg,${stops})`;
  };

  function backgroundLayer(base, i, count) {
    const path = base.concat("layers", i);
    const l = get(path) || {}, k = key(path);
    const kind = l.gradient ? "Gradient" : l.pattern ? "Pattern" : "Picture";
    const head = el("div", { class: "te-slot-head" }, el("span", { class: "te-label" }, kind),
      l.asset ? imgPic(assetUrl(l.asset)) : l.pattern ? tilePic(patternUrl(l.pattern)) : cssPic("width:100%;height:100%;background:" + gradientCss(l.gradient || {})),
      button("↑", () => change(C.move(doc, base.concat("layers"), i, -1)), { "data-k": k + ".up", "aria-label": "Move up", disabled: i === 0 }),
      button("↓", () => change(C.move(doc, base.concat("layers"), i, 1)), { "data-k": k + ".down", "aria-label": "Move down", disabled: i === count - 1 }),
      button("Remove", () => set(path, undefined), { "data-k": k + ".remove" }));
    let body = null;
    if (l.pattern) {
      body = [picked(path.concat("pattern"), choices.patterns.map((p) => ({ v: p.name, label: p.name, pic: tilePic(p.url) })), "Pattern"),
        colour("Colour", path.concat("color"), doc.accent), number("Scale", path.concat("scale"), 0.5, 3, 0.1, 1)];
    } else if (l.gradient) {
      const stops = get(path.concat("gradient", "stops")) || [];
      body = [picked(path.concat("gradient", "type"), choices.gradients.map((t) => ({ v: t, label: t, pic: cssPic("width:100%;height:100%;background:" + gradientCss({ type: t, stops: ["#e8c060", "#202040"] })), caption: true })), "Kind of gradient"),
        number("Angle", path.concat("gradient", "angle"), 0, 360, 5, 180),
        stops.map((_, j) => el("div", { class: "te-stop" }, colour("Colour", path.concat("gradient", "stops", j, "color"), "#000000"),
          number("Strength", path.concat("gradient", "stops", j, "alpha"), 0, 1, 0.05, 1),
          stops.length > 2 ? button("Remove", () => set(path.concat("gradient", "stops", j), undefined), { "data-k": k + ".stop" + j }) : null)),
        stops.length < 6 ? button("+ Add a colour", () => set(path.concat("gradient", "stops", stops.length), { color: "#000000" }), { "data-k": k + ".addstop" }) : null];
    }
    return el("div", { class: "te-card" }, head, body,
      el("details", { open: !!ui[k + ".more"], ontoggle: (e) => { ui[k + ".more"] = e.target.open; } }, el("summary", { "data-k": k + ".more" }, "Fit and blending"),
        select("Fit", path.concat("fit"), [["", "default"]].concat(choices.fits.map((f) => [f, f]))),
        l.fit === "size" ? number("Width", path.concat("size"), 16, 2560, 8, 400) : null,
        number("Sideways", path.concat("x"), 0, 100, 1, 50), number("Up and down", path.concat("y"), 0, 100, 1, 50),
        number("Visibility", path.concat("opacity"), 0, 1, 0.05, 1),
        select("Blending", path.concat("blend"), choices.blends.map((b) => [b, b]), "normal"),
        select("Fading", path.concat("fade"), choices.fades.map((f) => [f, f]), "none")));
  }
  const patternUrl = (name) => (choices.patterns.find((p) => p.name === name) || { url: "" }).url;

  function backgroundSection() {
    return [hint("A background covers an uploaded home picture; the picture comes back when the theme is cleared.")].concat(
      [["hero", "Behind the hero"], ["page", "Behind the page"]].map(([which, title]) => {
        const base = ["backgrounds", which];
        const layers = get(base.concat("layers")) || [];
        const add = (l) => set(base.concat("layers", layers.length), l);
        const k = "add-bg-" + which;
        const room = layers.length < choices.limits.bg_layers;
        const picking = ui.picker === k || ui.picker === "gallery:" + k;
        return group(title,
          layers.map((_, i) => backgroundLayer(base, i, layers.length)),
          room ? el("div", { class: "te-actions" },
            button("+ Pattern", () => add({ pattern: "parchment" }), { "data-k": k + ".pattern" }),
            button("+ Gradient", () => add({ gradient: { type: "linear", angle: 180, stops: [{ color: C.hex6(doc.bg) || "#101018" }, { color: C.hex6(doc.bg3) || "#303050" }] } }), { "data-k": k + ".gradient" }),
            button("+ Picture", () => { ui.picker = picking ? null : k; render(); }, { "data-k": k, "aria-expanded": String(picking) })) : null,
          room && picking ? drawingPicker(k, [], "emblems", false, (d, s) => C.write(d, base.concat("layers", layers.length), s)) : null,
          colour("Dimming colour", base.concat("overlay", "color"), doc.bg),
          number("Dimming", base.concat("overlay", "strength"), 0, 1, 0.05, 0));
      }));
  }

  function ambienceControls(path) {
    const a = get(path) || undefined;
    const kind = a ? a.kind : undefined;
    return [pictures("Atmosphere", key(path), kind, [{ v: undefined, label: "none", caption: true }].concat(choices.ambience.map((x) => ({ v: x.name, label: x.name, pic: maskPic(`/static/theme/ambience/${x.name}.svg`, x.color), caption: true }))),
      (v) => set(path, v ? Object.assign({}, a, { kind: v }) : undefined)),
      a ? [colour("Colour", path.concat("color"), (choices.ambience.find((x) => x.name === kind) || {}).color), number("Amount", path.concat("amount"), 0, 1, 0.05, 0.4),
        number("Speed", path.concat("speed"), 0.5, 2, 0.1, 1), select("Where", path.concat("where"), [["hero", "behind the hero"], ["page", "behind the page"]], "hero")] : null];
  }

  const atmosphereSection = () => [group("Atmosphere", ambienceControls(["ambience"]))];

  function shapeSection() {
    const box = (style) => cssPic("width:70%;height:60%;box-sizing:border-box;background:#3a3a52;" + style);
    const SETS = { parchment: "border:2px solid #c9a860;border-radius:4px;background:#d8c49a", terminal: "border:1px solid #40ff90;background:#04140a", steel: "border:2px solid #aab4c4;border-radius:2px;box-shadow:2px 2px 0 #000",
      velvet: "border:1px solid #c04870;border-radius:10px;background:#3a0d22", paper: "background:#f0ece0;box-shadow:0 2px 6px #000", glass: "border:1px solid #9cd8ff;border-radius:10px;background:rgba(160,216,255,.25)" };
    const CORNERS = { sharp: "border-radius:0", soft: "border-radius:6px", round: "border-radius:14px", cut: "clip-path:polygon(20% 0,100% 0,100% 80%,80% 100%,0 100%,0 20%)" };
    const LINES = { none: "border:0", thin: "border:1px solid #e8c060", thick: "border:4px solid #e8c060", double: "border:5px double #e8c060", dashed: "border:2px dashed #e8c060" };
    const DEPTHS = { flat: "", soft: "box-shadow:0 3px 8px #000", hard: "box-shadow:4px 4px 0 #000", glow: "box-shadow:0 0 10px #e8c060" };
    const opts = (names, styles) => [{ v: undefined, label: "default", caption: true }].concat(names.map((n) => ({ v: n, label: n, pic: box(styles[n] || ""), caption: true })));
    const area = ui.area, base = ["areas", area];
    const frame = get(["ornaments", "frame"]);
    return [group("Matched set", picked(["shape", "set"], opts(choices.sets, SETS), "Matched set")),
      group("Corners", picked(["shape", "corners"], opts(choices.corners, CORNERS), "Corners")),
      group("Lines", picked(["shape", "lines"], opts(choices.lines, LINES), "Lines")),
      group("Depth", picked(["shape", "depth"], opts(choices.depths, DEPTHS), "Depth")),
      group("Frame", slot("Frame", ["ornaments", "frame"], choices.frames, "frames", false),
        frame ? [number("Slice", ["ornaments", "frame", "slice"], 10, 45, 1, 30), number("Width", ["ornaments", "frame", "width"], 6, 32, 1, 16),
          el("div", { class: "te-actions", role: "group", "aria-label": "Put the frame on" }, ["card", "panel", "dialog", "hero"].map((w) => {
            const on = get(["ornaments", "frame", "on"]) || ["card", "panel", "dialog", "hero"];
            return el("label", { class: "te-check" }, el("input", { type: "checkbox", "data-k": "frame.on." + w, checked: on.includes(w), onchange: (e) => {
              const next = ["card", "panel", "dialog", "hero"].filter((x) => (x === w ? e.target.checked : on.includes(x)));
              set(["ornaments", "frame", "on"], next.length ? next : undefined);
            } }), el("span", {}, w));
          }))] : null),
      group("Ornaments", slot("Divider", ["ornaments", "divider"], choices.dividers, "dividers", true),
        slot("Mark by headings", ["ornaments", "heading"], choices.emblems, "emblems", false),
        get(["ornaments", "heading"]) ? select("Mark is", ["ornaments", "heading", "place"], [["before", "before the heading"], ["after", "after the heading"]], "before") : null,
        slot("List bullet", ["ornaments", "bullet"], choices.emblems, "emblems", false)),
      group("Your own mark in the bar", slot("Logo", ["brand", "logo"], choices.emblems, "emblems", false),
        row("Name in the bar", el("input", { type: "text", maxlength: 24, "data-k": "brand.text", "aria-label": "Name in the bar", value: get(["brand", "text"]) || "", onchange: (e) => set(["brand", "text"], e.target.value.trim() || undefined) }), reset(["brand", "text"])),
        get(["brand", "logo"]) ? check("Use the logo as the browser tab icon", ["brand", "tab_icon"]) : null),
      group("One part at a time",
        row("Part", (() => { const s = el("select", { "data-k": "area", "aria-label": "Part", onchange: (e) => { ui.area = e.target.value; render(); } }, choices.areas.map((a) => el("option", { value: a }, words(a)))); s.value = area; return s; })()),
        colour("Background colour", base.concat("bg"), doc.bg2), colour("Text colour", base.concat("text"), doc.text), colour("Border colour", base.concat("border"), doc.border),
        number("Corner radius", base.concat("radius"), 0, 24, 1, 4), number("Border width", base.concat("border_width"), 0, 4, 1, 1),
        select("Border style", base.concat("border_style"), [["", "default"]].concat(choices.border_styles.map((b) => [b, b]))),
        select("Shadow", base.concat("shadow"), [["", "default"]].concat(choices.depths.map((d) => [d, d]))),
        number("See-through", base.concat("alpha"), 0.7, 1, 0.05, 1),
        area === "heading" ? [select("Letters", base.concat("case"), [["", "default"], ["none", "no change"], ["upper", "capitals"], ["small-caps", "small capitals"]]),
          number("Weight", base.concat("weight"), 300, 900, 100, 700), number("Letter spacing", base.concat("spacing"), -0.05, 0.3, 0.01, 0)] : null),
      group("Colours of the kinds of entry", choices.kinds.map((x) => colour(words(x.name), ["kinds", x.name], x.color)))];
  }

  // ---- fonts ----

  const loaded = new Set();
  function loadFont(f) {
    if (loaded.has(f.family) || !window.FontFace) return;
    loaded.add(f.family);
    const ranges = { latin: "U+0000-00FF,U+2000-206F", "latin-ext": "U+0100-02FF", cyrillic: "U+0301,U+0400-045F,U+0490-0491,U+04B0-04B1,U+2116" };
    const weight = Math.min(...f.files.map((x) => x.weight));
    for (const file of f.files.filter((x) => x.weight === weight)) {
      const face = new FontFace(f.family, `url("/static/theme/fonts/${file.file}")`, { weight: String(file.weight), unicodeRange: ranges[file.script] || ranges.latin });
      face.load().then((x) => document.fonts.add(x)).catch(() => {});
    }
  }

  function fontControl(label, k) {
    const value = doc[k];
    const first = String(value || "").split(",")[0].trim().replace(/^['"]|['"]$/g, "");
    const family = choices.fonts.find((f) => f.family.toLowerCase() === first.toLowerCase());
    const mine = themeFonts().includes(first) ? first : null;
    const s = el("select", { "data-k": k, "aria-label": label, onchange: (e) => {
      const f = choices.fonts.find((x) => x.family === e.target.value);
      set([k], e.target.value === "" ? undefined : f ? C.fontStack(f.family, f.category) : e.target.value);
    } }, el("option", { value: "" }, "default"),
      themeFonts().map((n) => own("option", { value: n }, n)),
      choices.fonts.map((f) => own("option", { value: f.family }, f.family + (f.cyrillic ? " · кириллица" : ""))),
      value && !family && !mine ? own("option", { value }, value) : null);
    s.value = family ? family.family : mine || value || "";
    if (family) loadFont(family);
    if (mine && window.FontFace && assetUrl(mine) && !loaded.has("nd-ed-" + mine)) {
      loaded.add("nd-ed-" + mine);
      new FontFace("nd-ed-" + mine, `url("${assetUrl(mine)}")`).load().then((x) => document.fonts.add(x)).catch(() => {});
    }
    const shownFamily = family ? `'${family.family}'` : mine ? `'nd-ed-${mine}'` : "inherit";
    return el("div", {}, row(label, s), own("p", { class: "te-sample", style: `font-family:${shownFamily}, serif` }, "The Golden Worm wakes. Золотой червь просыпается. 0123"));
  }

  function fontsSection() {
    return [group("Fonts", fontControl("Text", "font"), fontControl("Headings", "font_heading"), fontControl("Display title", "font_display"),
      select("Spacing of the title", ["hero_letter_spacing"], [["", "default"], ["-0.02em", "tight"], ["0.05em", "a little wider"], ["0.15em", "wide"], ["0.3em", "very wide"]])),
      group("Your own font file",
        el("label", { class: "te-check" }, el("input", { type: "checkbox", "data-k": "font-rights", checked: fontRights, onchange: (e) => { fontRights = e.target.checked; render(); } }), el("span", {}, "I may use the fonts in this file")),
        fontRights ? uploadButton("font-upload", "Upload a font", ".woff2,.ttf,.otf", (d, name) => C.write(d, ["font_heading"], name)) : hint("Tick the box to upload a font."))];
  }

  // ---- moods ----

  function moodCard(name) {
    const base = ["moods", name];
    const m = get(base) || {};
    const bg = (which) => {
      const l = (get(base.concat("backgrounds", which, "layers")) || [])[0];
      const s = el("select", { "data-k": key(base) + ".bg." + which, "aria-label": which === "hero" ? "Behind the hero" : "Behind the page",
        onchange: (e) => set(base.concat("backgrounds", which), e.target.value ? { layers: [{ pattern: e.target.value }] } : undefined) },
        el("option", { value: "" }, "same as the theme"), choices.patterns.map((p) => el("option", { value: p.name }, p.name)));
      s.value = (l && l.pattern) || "";
      return row(which === "hero" ? "Behind the hero" : "Behind the page", s);
    };
    const amb = el("select", { "data-k": key(base) + ".amb", "aria-label": "Atmosphere",
      onchange: (e) => set(base.concat("ambience"), e.target.value === "" ? undefined : e.target.value === "-" ? false : { kind: e.target.value }) },
      el("option", { value: "" }, "same as the theme"), el("option", { value: "-" }, "none"), choices.ambience.map((a) => el("option", { value: a.name }, a.name)));
    amb.value = m.ambience === false ? "-" : (get(base.concat("ambience")) || {}).kind || "";
    const emblem = get(["hero", "emblem"]);
    return el("div", { class: "te-card", "data-mood": name },
      el("div", { class: "te-slot-head" }, own("strong", {}, m.label || words(name)), button("Remove", () => set(base, undefined), { "data-k": key(base) + ".remove" })),
      row("Name", el("input", { type: "text", maxlength: 40, "data-k": key(base) + ".label", "aria-label": "Name", value: m.label || "", onchange: (e) => set(base.concat("label"), e.target.value.trim() || undefined) })),
      [["accent", "Accent colour"], ["bg", "Page background"], ["bg2", "Panels"], ["bg3", "Fields"], ["text", "Text"], ["text_dim", "Quiet text"]].map(([k, label]) => colour(label, base.concat(k), doc[k])),
      row("Atmosphere", amb), bg("hero"), bg("page"),
      titleControls(base.concat("hero"), false),
      emblem ? el("label", { class: "te-check" }, el("input", { type: "checkbox", "data-k": key(base) + ".emblem", checked: !!get(base.concat("hero", "emblem")),
        onchange: (e) => set(base.concat("hero", "emblem"), e.target.checked ? C.clone(emblem) : undefined) }), el("span", {}, "Its own copy of the emblem (change it in the JSON tab)")) : null);
  }

  function moodsSection() {
    const names = Object.keys(doc.moods || {});
    const add = () => {
      const label = ui.moodName.trim();
      const name = C.assetName(label.replace(/[^A-Za-z0-9 _-]/g, "") || "mood", names.concat("normal")).slice(0, 32);
      ui.moodName = "";
      set(["moods", name], { label: label || words(name), accent: C.hex6(doc.accent) || "#c43a2e" });
    };
    return [hint("A mood is a look switched on during play. The preview shows the Normal look."),
      group("Moods", names.map(moodCard),
        names.length < choices.limits.moods ? row("New mood", el("input", { type: "text", maxlength: 40, "data-k": "mood-name", "aria-label": "Name of the new mood", value: ui.moodName, oninput: (e) => { ui.moodName = e.target.value; },
          onkeydown: (e) => { if (e.key === "Enter") { e.preventDefault(); add(); } } }), button("+ Add", add, { "data-k": "mood-add" })) : null)];
  }

  // ---- start ----

  async function paletteFrom(query) {
    const r = await fetch(`/worlds/${world}/theme/palette.json?${query}`, { credentials: "same-origin" });
    const d = await r.json().catch(() => ({}));
    if (!r.ok || !d.ok) { say(d.detail || "That did not work.", true); return null; }
    return d;
  }
  async function fromPicture(url) {
    // the server cannot decode AVIF, which the app's own uploads are
    let r = /\.avif$/i.test(url) ? null : await fetch(`/worlds/${world}/theme/palette.json?` + new URLSearchParams({ picture: url }), { credentials: "same-origin" });
    if (!r || r.status === 422) {
      // a picture the server cannot decode: send what the browser sees of it
      try {
        const canvas = await drawn(await (await fetch(url, { credentials: "same-origin" })).blob(), 24);
        const px = canvas.getContext("2d").getImageData(0, 0, canvas.width, canvas.height).data;
        let sample = "";
        for (let i = 0; i < px.length; i += 4) if (px[i + 3] >= 128) sample += [px[i], px[i + 1], px[i + 2]].map((v) => v.toString(16).padStart(2, "0")).join("");
        r = await fetch(`/worlds/${world}/theme/palette.json?sample=${sample}`, { credentials: "same-origin" });
      } catch (e) { return say("That picture could not be read.", true); }
    }
    const d = await r.json().catch(() => ({}));
    if (!r.ok || !d.ok) return say(d.detail || "That did not work.", true);
    ui.seeds = d.seeds;
    ui.picker = null;
    render();
  }
  async function fromSeed(seed) {
    ui.seed = seed;
    const d = await paletteFrom(new URLSearchParams(Object.assign({ seed, base: ui.base }, ui.feel ? { feel: ui.feel } : {})));
    if (!d) return;
    let next = C.write(doc, ["palette"], undefined);
    for (const [k, v] of Object.entries(d.palette)) next = C.write(next, [k], v);
    change(next);
  }

  async function fromLook(id) {
    const r = await fetch(`/worlds/${world}/theme/gallery/${id}.json`, { credentials: "same-origin" });
    const d = await r.json().catch(() => null);
    if (!r.ok || !d) return say("That did not work.", true);
    change(d);
  }

  function startSection() {
    const presets = choices.presets.map((p) => {
      const bar = ["bg", "accent", "neon2", "neon3"].map((k) => el("i", { style: "background:" + (C.hex6(p.keys[k]) || "#000") }));
      return el("button", { type: "button", class: "te-choice te-choice--captioned", "data-k": "preset=" + p.key, "data-i18n-skip": true, title: p.keys.name, onclick: () => {
        let next = doc;
        for (const k of COLOURS.map((c) => c[0]).concat(["font", "font_heading", "font_display", "hero_letter_spacing", "hero_graphic", "name", "palette"])) next = C.write(next, [k], p.keys[k]);
        change(next);
      } }, el("span", { class: "te-swatch", "aria-hidden": "true" }, bar), own("span", { class: "te-cap" }, p.keys.name));
    });
    const sel = (k, label, list) => {
      const s = el("select", { "data-k": "seed." + k, "aria-label": label, onchange: (e) => { ui[k] = e.target.value; } }, list.map(([v, t]) => el("option", { value: v }, t)));
      s.value = ui[k];
      return row(label, s);
    };
    const showing = ui.picker === "seed-gallery";
    const looks = (choices.gallery || []).map((l) => el("button", { type: "button", class: "te-choice te-choice--captioned", "data-k": "look=" + l.id, "data-i18n-skip": true, title: l.name, "aria-label": l.name, onclick: () => fromLook(l.id) },
      el("span", { class: "te-pic te-pic--look", "aria-hidden": "true" }, el("img", { src: l.thumb, alt: "", loading: "lazy" })), own("span", { class: "te-cap" }, l.name)));
    return [looks.length ? group("Start from a ready-made look", hint("Replaces the whole theme; undo brings yours back."), el("div", { class: "te-choices" }, looks)) : null,
      group("Start from a preset", hint("Sets the colours and fonts; the rest of your theme stays."), el("div", { class: "te-choices" }, presets)),
      group("Start from one colour",
        row("Colour", el("input", { type: "color", "data-k": "seed", "aria-label": "Colour", value: ui.seed, oninput: (e) => { ui.seed = e.target.value; } })),
        sel("base", "Light or dark", [["dark", "dark"], ["light", "light"]]),
        sel("feel", "Feel", [["", "as the colour is"], ["muted", "muted"], ["vivid", "vivid"], ["warm", "warm"], ["cold", "cold"], ["mono", "one colour only"]]),
        button("Make the colours", () => fromSeed(ui.seed), { "data-k": "seed-make", class: "te-btn te-btn--main" })),
      choices.pictures.length ? group("Start from a picture",
        button("Choose a picture of this world", () => { ui.picker = showing ? null : "seed-gallery"; render(); }, { "data-k": "seed-picture", "aria-expanded": String(showing) }),
        showing ? el("div", { class: "te-choices" }, choices.pictures.map((url, i) => el("button", { type: "button", class: "te-choice", "data-k": "seed-pic" + i, "data-i18n-skip": true, title: url.split("/").pop(), "aria-label": url.split("/").pop(),
          onclick: () => fromPicture(url) }, imgPic(url)))) : null,
        ui.seeds.length ? el("div", { class: "te-choices", role: "group", "aria-label": "Colours of the picture" }, ui.seeds.map((s, i) =>
          el("button", { type: "button", class: "te-choice", "data-k": "seed-of" + i, "data-i18n-skip": true, title: s, "aria-label": s, onclick: () => fromSeed(s) }, cssPic("width:100%;height:100%;background:" + s)))) : null) : null,
      group("Colours", row("Name of the theme", el("input", { type: "text", maxlength: 120, "data-k": "name", "aria-label": "Name of the theme", value: doc.name || "", onchange: (e) => set(["name"], e.target.value.trim() || undefined) })),
        COLOURS.map(([k, label]) => colour(label, [k], k === "accent" ? choices.accent : getComputedStyle(document.documentElement).getPropertyValue("--" + k.replace("_", "-")).trim())))];
  }

  // ---- JSON ----

  function jsonSection() {
    const error = el("p", { class: "te-error", role: "alert", hidden: true });
    let wait = null;
    const box = el("textarea", { id: "te-json", "data-k": "json", spellcheck: "false", rows: 20, "aria-label": "The theme file", oninput: (e) => {
      clearTimeout(wait);
      wait = setTimeout(() => {
        let v;
        try { v = JSON.parse(e.target.value || "{}"); } catch (err) { v = null; }
        if (!v || typeof v !== "object" || Array.isArray(v)) { error.textContent = "This is not a theme file yet (JSON)."; error.hidden = false; return; }
        error.hidden = true;
        change(v, "json", false);
      }, 200);
    } });
    box.value = JSON.stringify(doc, null, 2);
    return [hint("The same theme as text. Settings the editor does not show stay as written."), box, error];
  }

  const SECTIONS = { start: startSection, hero: heroSection, background: backgroundSection, atmosphere: atmosphereSection, shape: shapeSection, fonts: fontsSection, moods: moodsSection, json: jsonSection };

  // ---- the frame of the editor ----

  const status = el("span", { class: "te-status", role: "status" });
  const problems = el("div", { class: "te-problems", hidden: true });
  const undoButton = button("↶ Undo", () => step("undo"), { "data-k": "undo" });
  const redoButton = button("↷ Redo", () => step("redo"), { "data-k": "redo" });
  const tabs = el("div", { class: "te-tabs", role: "tablist", "aria-label": "Parts of the theme" });
  const panel = el("div", { class: "te-panel", role: "tabpanel", id: "te-panel" });

  function step(which) {
    const next = hist[which](doc);
    if (next === null) return;
    doc = next;
    schedule();
    render();
  }
  function marks() {
    const can = hist.can();
    undoButton.disabled = !can.undo;
    redoButton.disabled = !can.redo;
  }

  function say(text, bad) {
    status.textContent = text;
    status.classList.toggle("te-error", !!bad);
  }

  function render() {
    const focus = document.activeElement && host.contains(document.activeElement) ? document.activeElement.dataset.k : null;
    const scroll = window.scrollY;
    for (const b of tabs.children) {
      const on = b.dataset.section === tab;
      b.setAttribute("aria-selected", String(on));
      b.tabIndex = on ? 0 : -1;
    }
    panel.replaceChildren(...[SECTIONS[tab]()].flat(Infinity).filter(Boolean));
    marks();
    if (focus) {
      const again = host.querySelector(`[data-k="${CSS.escape(focus)}"]`);
      if (again && again !== document.activeElement) again.focus({ preventScroll: true });
    }
    window.scrollTo(window.scrollX, scroll);
  }

  // ---- saving ----

  function schedule() {
    dirty = true;
    refused = false;
    say("Not saved yet");
    clearTimeout(timer);
    timer = setTimeout(save, SAVE_AFTER_MS);
  }
  function save() {
    clearTimeout(timer);
    if (inflight) return inflight.then(() => (dirty ? save() : undefined));
    dirty = false;
    const sent = doc;
    say("Saving…");
    inflight = fetch(`/worlds/${world}/theme/draft/save`, { method: "POST", credentials: "same-origin", headers: { "Content-Type": "application/json", Accept: "application/json" }, body: JSON.stringify({ theme: sent, font_rights: fontRights, base }) })
      .then((r) => r.json().then((d) => ({ ok: r.ok && d.ok, d })))
      .then(({ ok, d }) => {
        showNotes(ok ? [] : d.notes || []);
        // still unsaved: Apply must not publish the older draft in its place
        if (!ok) { dirty = true; refused = true; return say(d.detail || "Not saved.", true); }
        refused = false;
        files = d.assets;
        const before = JSON.stringify(doc);
        doc = C.markStored(doc, sent, files);
        hist.rewrite((old) => C.markStored(old, sent, files));
        showDraft(d);
        say("Saved as your draft");
        if (window.ndThemePreview && window.ndThemePreview.reload) window.ndThemePreview.reload(d.version + "-" + ++saves);
        if (JSON.stringify(doc) !== before && !dirty) render();
      })
      .catch(() => { dirty = true; say("Not saved: the server did not answer.", true); })
      .finally(() => { inflight = null; });
    return inflight;
  }

  function showNotes(notes) {
    problems.hidden = !notes.length;
    problems.replaceChildren(el("ul", { class: "theme-list" }, notes.map((n) => own("li", {}, n.text))));
  }

  function showDraft(d) {
    let box = document.getElementById("theme-draft");
    if (!box) {
      const template = document.getElementById("theme-draft-template");
      box = template.content.firstElementChild.cloneNode(true);
      template.before(box);
    }
    box.querySelector(".td-name").textContent = d.name || "";
    box.querySelector(".td-untitled").hidden = !!d.name;
    box.querySelector(".td-summary").textContent = d.detail;
    box.querySelector(".td-stale").hidden = !d.stale;
    box.querySelector(".td-notes").replaceChildren(...d.notes.map((n) => own("li", {}, n.text)));
    box.querySelector(".td-contrast-head").hidden = !d.contrast.length;
    box.querySelector(".td-contrast").replaceChildren(...d.contrast.map((n) => own("li", {}, n)));
    const h = document.querySelector(".theme-preview h2");
    if (h) h.textContent = "Preview of the draft";
  }

  // Apply, Discard, a preset or an import must not overtake the last change
  document.addEventListener("submit", (e) => {
    if (!dirty && !inflight) return;
    const form = e.target, submitter = e.submitter;
    // Discard, a preset or an import replace the refused change; only Apply would publish something else than what is on the page
    if (refused && !inflight && !/\/theme\/draft\/apply$/.test(form.getAttribute("action") || "")) { dirty = false; refused = false; return; }
    e.preventDefault();
    e.stopImmediatePropagation();
    Promise.resolve(dirty ? save() : inflight).then(() => { if (!dirty) form.requestSubmit(submitter); });
  }, true);
  window.addEventListener("beforeunload", (e) => { if (dirty || inflight) { e.preventDefault(); e.returnValue = ""; } });
  document.addEventListener("keydown", (e) => {
    if (!(e.ctrlKey || e.metaKey) || e.target.matches("input[type=text], input[type=number], textarea")) return;
    const k = e.key.toLowerCase();
    if (k === "z") { e.preventDefault(); step(e.shiftKey ? "redo" : "undo"); } else if (k === "y") { e.preventDefault(); step("redo"); }
  });

  // on a phone the preview stays in view above the controls, unless switched off
  function pin() {
    const work = host.closest(".theme-work"), bar = document.querySelector(".topbar");
    if (!work) return;
    const top = bar && getComputedStyle(bar).position === "sticky" ? bar.offsetHeight : 0;
    work.style.setProperty("--te-top", top + "px");
  }

  // the small preview of a narrow screen starts at the hero, which is what most of the controls change
  const frame = document.getElementById("theme-frame");
  if (frame) frame.addEventListener("load", () => {
    try {
      const work = host.closest(".theme-work"), hero = frame.contentDocument.querySelector(".hero");
      if (hero && window.innerWidth < 1100 && !work.classList.contains("theme-work--unpinned")) frame.contentWindow.scrollTo(0, Math.max(0, hero.getBoundingClientRect().top + frame.contentWindow.scrollY - 60));
    } catch (e) { /* not loaded */ }
  });

  async function start() {
    const r = await fetch(`/worlds/${world}/theme/editor.json`, { credentials: "same-origin" });
    const d = await r.json().catch(() => ({}));
    if (!r.ok || !d.ok) { host.append(el("p", { class: "te-error" }, "The editor could not be loaded.")); return; }
    doc = d.theme; choices = d.choices; files = d.assets; choices.accent = d.accent; base = d.base;
    ui.seed = C.hex6(doc.accent || d.accent) || ui.seed;
    for (const [id, label] of TABS) {
      tabs.append(el("button", { type: "button", role: "tab", class: "te-tab", "data-section": id, "data-k": "tab." + id, "aria-controls": "te-panel",
        onclick: () => { tab = id; ui.picker = null; render(); },
        onkeydown: (e) => {
          const by = e.key === "ArrowRight" ? 1 : e.key === "ArrowLeft" ? -1 : 0;
          if (!by) return;
          e.preventDefault();
          tab = TABS[(TABS.findIndex((t) => t[0] === id) + by + TABS.length) % TABS.length][0];
          ui.picker = null;
          render();
          tabs.querySelector(`[data-section="${tab}"]`).focus();
        } }, label));
    }
    const pinned = el("label", { class: "te-check te-pin" }, el("input", { type: "checkbox", checked: true, "data-k": "pin", onchange: (e) => host.closest(".theme-work").classList.toggle("theme-work--unpinned", !e.target.checked) }), el("span", {}, "Keep the preview in view"));
    host.append(el("h2", {}, "Editor"), el("div", { class: "te-bar" }, undoButton, redoButton, status), pinned, problems, tabs, panel);
    render();
    pin();
    window.addEventListener("resize", pin);
    host.dataset.ready = "1";
  }
  start();
})();
