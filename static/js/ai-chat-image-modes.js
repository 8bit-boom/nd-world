"use strict";
// The Images workflows of Unsloth Studio on the image tab: Create (as before), Edit, Transform, Inpaint, Extend, Upscale, Reference. A bar of modes above the prompt shows
// what the chosen one needs: a source picture (all but Create), a painted mask (Inpaint), margins to add (Extend), a factor and upscaler (Upscale), reference pictures
// (Edit, Reference). The request body gets `mode` and the fields the server hands to Studio (see imagegen_studio in ai.rs). Loaded after ai-chat-image.js, whose
// globals it wraps: _igBuildBody, igGenerate, igSendToImg2Img and the source picture _igInitImageB64.
(function () {
  const host = document.getElementById("ig-modes");
  if (!host) return;
  const panel = document.getElementById("ig-mode-panel");
  const MODES = [
    ["create", "✨ Create", "Make a picture from the prompt"],
    ["edit", "✏ Edit", "Change a picture by describing what to change (needs a model that edits)"],
    ["transform", "🪄 Transform", "Start from a picture and redraw it with the prompt"],
    ["inpaint", "🖌 Inpaint", "Paint over a part of a picture and redraw only that"],
    ["extend", "⤢ Extend", "Make the canvas bigger and fill the new margins"],
    ["upscale", "🔍 Upscale", "Make a picture bigger, with more detail"],
    ["reference", "🖼 Reference", "Draw a new picture guided by reference pictures"],
  ];
  const NEEDS = { transform: "img2img", inpaint: "inpaint", extend: "inpaint", edit: "edit", reference: "reference", upscale: "img2img" };
  const DEFAULT_STRENGTH = { transform: 0.65, inpaint: 0.75, extend: 0.9, upscale: 0.3 };
  const el = (tag, cls, text) => { const e = document.createElement(tag); if (cls) e.className = cls; if (text != null) e.textContent = text; return e; };
  const st = {
    mode: "create", caps: null, refs: [], strength: Object.assign({}, DEFAULT_STRENGTH),
    ext: { top: 0, right: 0, bottom: 0, left: 0 }, factor: 2, upModel: "", blur: 8, onlyMasked: false, padding: 32, brush: 48, erase: false,
    img: null, mask: null, maskFor: "",
  };

  const css = document.createElement("style");
  css.textContent = `
.ig-modes{display:flex;flex-wrap:wrap;gap:.25rem;margin:.2rem 0 .4rem}
.ig-mode{background:var(--bg3);border:1px solid var(--border);color:var(--text-dim);border-radius:99px;padding:.28rem .7rem;font:inherit;font-size:.76rem;cursor:pointer}
.ig-mode:hover{color:var(--text);border-color:var(--neon)}
.ig-mode[aria-pressed=true]{color:var(--neon);border-color:var(--neon);background:rgba(0,240,255,.08)}
.ig-mode.ig-mode-warn{opacity:.6}
.ig-mp{display:flex;flex-direction:column;gap:.5rem;border:1px solid var(--border);border-radius:8px;padding:.6rem;margin-bottom:.5rem;background:var(--bg2)}
.ig-mp-row{display:flex;flex-wrap:wrap;gap:.4rem;align-items:center;font-size:.76rem;color:var(--text-dim)}
.ig-mp-row input[type=number]{width:5.2rem}
.ig-mp-drop{border:1px dashed var(--border);border-radius:6px;padding:.6rem;text-align:center;font-size:.78rem;color:var(--text-dim);cursor:pointer;position:relative}
.ig-mp-drop.over{border-color:var(--neon);background:rgba(0,240,255,.06)}
.ig-mp-drop input[type=file]{position:absolute;inset:0;opacity:0;cursor:pointer;width:100%;height:100%}
.ig-mp-canvas{max-width:100%;border:1px solid var(--border);border-radius:4px;touch-action:none;cursor:crosshair;background:#111}
.ig-mp-refs{display:flex;flex-wrap:wrap;gap:.4rem}
.ig-mp-ref{position:relative}
.ig-mp-ref img{height:64px;border-radius:4px;border:1px solid var(--border);display:block}
.ig-mp-ref button{position:absolute;top:-6px;right:-6px;background:var(--bg);border:1px solid var(--border);color:var(--text);border-radius:50%;width:18px;height:18px;line-height:14px;font-size:.7rem;cursor:pointer;padding:0}
.ig-mp-btn{background:var(--bg3);border:1px solid var(--border);color:var(--text);border-radius:4px;padding:.2rem .55rem;font:inherit;font-size:.74rem;cursor:pointer}
.ig-mp-btn[aria-pressed=true],.ig-mp-btn:hover{border-color:var(--neon);color:var(--neon)}
.ig-mp-hint{font-size:.72rem;color:var(--text-dim);line-height:1.4}
.ig-modes,#ig-mode-panel{flex:0 0 auto}
#ig-prompt{min-height:84px}
#ig-mode-panel.on ~ .ig-field{flex:0 0 auto !important;min-height:auto !important}
.ig-mode-menu{position:fixed;z-index:100040;background:var(--bg2);border:1px solid var(--neon);border-radius:6px;padding:.25rem;display:flex;flex-direction:column;min-width:11rem;box-shadow:0 8px 28px rgba(0,0,0,.55)}
.ig-mode-menu button{background:none;border:0;color:var(--text);text-align:left;padding:.4rem .6rem;border-radius:4px;cursor:pointer;font:inherit;font-size:.82rem}
.ig-mode-menu button:hover{background:var(--bg3)}`;
  document.head.appendChild(css);

  // ── what the loaded model can do (Studio's status: workflows, upscale_models, conditioning) ──
  async function loadCaps() {
    try {
      const r = await fetch("/api/ai/unsloth/image/status", { credentials: "same-origin" });
      if (!r.ok) return;
      const d = await r.json();
      st.caps = d.status && typeof d.status === "object" ? d.status : d;
    } catch (e) { /* the bar still works: Studio refuses what the model cannot do, with its reason */ }
    gateControls();
    drawExtras();
    drawBar();
    if (st.mode === "upscale" || st.mode === "edit" || st.mode === "reference") drawPanel();
  }
  // The page's own controls that only some models have (SDXL: CLIP skip, CFG rescale, variation seed): hidden, with a note, when the loaded model says it has none
  function gateControls() {
    if (!st.caps) return;
    const sd = st.caps.sd_controls;
    const hide = (id, why) => { const n = document.getElementById(id); const f = n && (n.closest(".ig-field") || n.parentElement); if (f) { f.style.display = sd ? "" : "none"; f.title = sd ? "" : why; } };
    hide("ig-clipskip", "The loaded model has no CLIP skip");
    hide("ig-cfgrescale", "The loaded model has no CFG rescale");
    hide("ig-variation-seed", "The loaded model has no variation seed");
    const vs = document.getElementById("ig-variation-strength-row"); if (vs && !sd) vs.style.display = "none";
  }
  const supported = (m) => { const wf = st.caps && Array.isArray(st.caps.workflows) ? st.caps.workflows : []; return m === "create" || !wf.length || wf.includes(NEEDS[m]); };
  const maxRefs = () => Math.max(1, Math.min(9, ((st.caps && st.caps.conditioning && st.caps.conditioning.max_condition_images) || 5) - 1));

  function drawBar() {
    host.replaceChildren();
    MODES.forEach(([id, label, tip]) => {
      const b = el("button", "ig-mode" + (supported(id) ? "" : " ig-mode-warn"), label);
      b.type = "button"; b.setAttribute("aria-pressed", String(st.mode === id));
      b.title = tip + (supported(id) ? "" : ". The loaded model does not list this workflow; Studio will say if it cannot.");
      b.onclick = () => setMode(id);
      host.appendChild(b);
    });
  }
  // Studio's extras that work in every mode: the detailer (fix faces / hands after the picture is made) and the prompt upsampler (FLUX.3)
  const ext = { detailer: false, targets: "face", denoise: 0.5, enhance: "" };
  function extras() { return ext; }
  function drawExtras() {
    let box = document.getElementById("ig-mode-extras");
    if (!box) { box = el("div", "ig-mp-row"); box.id = "ig-mode-extras"; box.style.margin = ".1rem 0 .4rem"; host.parentNode.insertBefore(box, panel.nextSibling); }
    box.replaceChildren();
    const dl = el("label", ""); const dc = el("input"); dc.type = "checkbox"; dc.checked = ext.detailer; dc.onchange = () => { ext.detailer = dc.checked; drawExtras(); };
    dl.append(dc, document.createTextNode(" Fix faces / hands after (detailer)")); dl.title = "Studio finds the faces (or whatever you name) and redraws each one in detail. Needs a model with inpaint and Studio's SAM 3 download.";
    box.appendChild(dl);
    if (ext.detailer) {
      const t = el("input"); t.type = "text"; t.value = ext.targets; t.maxLength = 120; t.style.width = "9rem"; t.title = "What to fix: face, hand, or several: face, hand:2"; t.oninput = () => { ext.targets = t.value || "face"; };
      const d = el("input"); d.type = "number"; d.min = 0.05; d.max = 1; d.step = 0.05; d.value = ext.denoise; d.title = "How much the fixed parts change"; d.oninput = () => { ext.denoise = +d.value || 0.5; };
      box.append(t, el("span", "", "strength"), d);
    }
    if (st.caps && st.caps.supports_prompt_upsampler) {
      const sel = el("select", "ig-select"); sel.style.width = "auto"; sel.title = "FLUX.3 can rewrite your prompt into a richer one before drawing";
      [["", "Prompt upsampler: model default"], ["on", "Prompt upsampler: on"], ["off", "Prompt upsampler: off"]].forEach(([v, l]) => { const o = el("option", "", l); o.value = v; sel.appendChild(o); });
      sel.value = ext.enhance; sel.onchange = () => { ext.enhance = sel.value; };
      box.appendChild(sel);
    }
  }
  function setMode(m) {
    st.mode = m; panel.classList.toggle("on", m !== "create"); drawBar(); drawPanel();
    const old = document.getElementById("ig-i2i-section"); if (old) old.style.display = m === "create" ? "" : "none";   // the source picture lives in the panel for the other modes
    try { localStorage.setItem("nd_ig_mode", m); } catch (e) { /* ok */ }
  }

  // ── the source picture ──
  const fileToUrl = (file) => new Promise((res, rej) => { const r = new FileReader(); r.onload = () => res(r.result); r.onerror = () => rej(new Error("Could not read the file")); r.readAsDataURL(file); });
  function loadImage(url) { return new Promise((res, rej) => { const i = new Image(); i.onload = () => res(i); i.onerror = () => rej(new Error("Not a picture")); i.src = url; }); }
  async function setSource(url) {
    _igInitImageB64 = url;
    const prev = document.getElementById("ig-init-img"), box = document.getElementById("ig-i2i-preview");
    if (prev) prev.src = url; if (box) box.style.display = "block";
    st.img = await loadImage(url).catch(() => null);
    st.maskFor = ""; st.mask = null;
    drawPanel();
  }
  function sourceBox() {
    const wrap = el("div");
    const drop = el("div", "ig-mp-drop");
    drop.appendChild(document.createTextNode(_igInitImageB64 ? "Replace the source picture: drop one here, choose a file, or paste (Ctrl+V)" : "Source picture: drop one here, choose a file, or paste (Ctrl+V)"));
    const inp = el("input"); inp.type = "file"; inp.accept = "image/*"; inp.setAttribute("aria-label", "Source picture");
    inp.onchange = async () => { if (inp.files[0]) setSource(await fileToUrl(inp.files[0])); };
    drop.appendChild(inp);
    ["dragenter", "dragover"].forEach((t) => drop.addEventListener(t, (e) => { e.preventDefault(); drop.classList.add("over"); }));
    ["dragleave", "drop"].forEach((t) => drop.addEventListener(t, () => drop.classList.remove("over")));
    drop.addEventListener("drop", async (e) => { e.preventDefault(); const f = Array.from(e.dataTransfer.files).find((x) => x.type.startsWith("image/")); if (f) setSource(await fileToUrl(f)); });
    wrap.appendChild(drop);
    return wrap;
  }
  document.addEventListener("paste", async (e) => {
    if (st.mode === "create" || !document.getElementById("ig-mode-panel") || (e.target && /^(INPUT|TEXTAREA|SELECT)$/.test(e.target.tagName) && e.target.type !== "file")) return;
    const f = Array.from((e.clipboardData && e.clipboardData.files) || []).find((x) => x.type.startsWith("image/"));
    if (!f) return;
    e.preventDefault();
    const url = await fileToUrl(f);
    if (!_igInitImageB64 || st.mode === "create") setSource(url);
    else if ((st.mode === "edit" || st.mode === "reference") && _igInitImageB64) { if (st.refs.length < maxRefs()) { st.refs.push(url); drawPanel(); } }
    else setSource(url);
  });

  // ── the mask painter (Inpaint) ──
  function maskPainter() {
    const wrap = el("div");
    if (!st.img) { wrap.appendChild(el("div", "ig-mp-hint", "Choose the source picture, then paint over the part to redraw.")); return wrap; }
    const w = st.img.naturalWidth, h = st.img.naturalHeight;
    if (st.maskFor !== _igInitImageB64 || !st.mask) { st.mask = document.createElement("canvas"); st.mask.width = w; st.mask.height = h; st.maskFor = _igInitImageB64; }
    const maxW = Math.min(520, host.clientWidth || 520);
    const view = el("canvas", "ig-mp-canvas"); const scale = Math.min(1, maxW / w); view.width = Math.round(w * scale); view.height = Math.round(h * scale);
    const vctx = view.getContext("2d");
    const redraw = () => { vctx.clearRect(0, 0, view.width, view.height); vctx.drawImage(st.img, 0, 0, view.width, view.height); vctx.globalAlpha = 0.5; vctx.drawImage(st.mask, 0, 0, view.width, view.height); vctx.globalAlpha = 1; };
    redraw();
    let last = null;
    const at = (e) => { const r = view.getBoundingClientRect(); return { x: (e.clientX - r.left) * (w / r.width), y: (e.clientY - r.top) * (h / r.height) }; };
    const stroke = (a, b) => {
      const c = st.mask.getContext("2d");
      c.globalCompositeOperation = st.erase ? "destination-out" : "source-over";
      c.strokeStyle = c.fillStyle = "rgb(255,0,0)"; c.lineCap = "round"; c.lineJoin = "round"; c.lineWidth = st.brush;
      c.beginPath(); c.moveTo(a.x, a.y); c.lineTo(b.x, b.y); c.stroke();
      c.beginPath(); c.arc(b.x, b.y, st.brush / 2, 0, Math.PI * 2); c.fill();
      redraw();
    };
    view.addEventListener("pointerdown", (e) => { view.setPointerCapture(e.pointerId); last = at(e); stroke(last, last); });
    view.addEventListener("pointermove", (e) => { if (!last) return; const p = at(e); stroke(last, p); last = p; });
    ["pointerup", "pointercancel"].forEach((t) => view.addEventListener(t, () => { last = null; }));
    const tools = el("div", "ig-mp-row");
    const tool = (label, title, fn, pressed) => { const b = el("button", "ig-mp-btn", label); b.type = "button"; b.title = title; if (pressed != null) b.setAttribute("aria-pressed", String(pressed)); b.onclick = fn; tools.appendChild(b); return b; };
    const paint = tool("🖌 Paint", "Mark what to redraw", () => { st.erase = false; paint.setAttribute("aria-pressed", "true"); eraser.setAttribute("aria-pressed", "false"); }, !st.erase);
    const eraser = tool("⌫ Erase", "Take marks away", () => { st.erase = true; eraser.setAttribute("aria-pressed", "true"); paint.setAttribute("aria-pressed", "false"); }, st.erase);
    tool("Clear", "Remove every mark", () => { st.mask.getContext("2d").clearRect(0, 0, w, h); redraw(); });
    tool("Everything", "Mark the whole picture", () => { const c = st.mask.getContext("2d"); c.globalCompositeOperation = "source-over"; c.fillStyle = "rgb(255,0,0)"; c.fillRect(0, 0, w, h); redraw(); });
    tool("Invert", "Swap what is marked and what is not", () => {
      const c = st.mask.getContext("2d"), d = c.getImageData(0, 0, w, h);
      for (let i = 3; i < d.data.length; i += 4) { const on = d.data[i] > 0; d.data[i - 3] = 255; d.data[i - 2] = 0; d.data[i - 1] = 0; d.data[i] = on ? 0 : 255; }
      c.putImageData(d, 0, 0); redraw();
    });
    const sz = el("label", "", "Brush "); const range = el("input"); range.type = "range"; range.min = 4; range.max = Math.max(64, Math.round(Math.max(w, h) / 4)); range.value = Math.min(st.brush, range.max);
    range.oninput = () => { st.brush = +range.value; };
    sz.appendChild(range); tools.appendChild(sz);
    wrap.append(view, tools);
    return wrap;
  }
  // the mask as the server wants it: white = redraw, black = keep, at the source's own size
  function maskPng() {
    if (!st.mask) return "";
    const w = st.mask.width, h = st.mask.height;
    const tmp = document.createElement("canvas"); tmp.width = w; tmp.height = h;
    const t = tmp.getContext("2d"); t.fillStyle = "#fff"; t.fillRect(0, 0, w, h); t.globalCompositeOperation = "destination-in"; t.drawImage(st.mask, 0, 0);
    const out = document.createElement("canvas"); out.width = w; out.height = h;
    const o = out.getContext("2d"); o.fillStyle = "#000"; o.fillRect(0, 0, w, h); o.drawImage(tmp, 0, 0);
    return out.toDataURL("image/png");
  }
  function maskIsEmpty() {
    if (!st.mask) return true;
    const s = document.createElement("canvas"); s.width = 96; s.height = 96;
    const c = s.getContext("2d"); c.drawImage(st.mask, 0, 0, 96, 96);
    const d = c.getImageData(0, 0, 96, 96).data;
    for (let i = 3; i < d.length; i += 4) if (d[i] > 8) return false;
    return true;
  }

  // ── small control builders ──
  function slider(label, key, min, max, step, hint) {
    const row = el("div", "ig-mp-row");
    const val = el("span", "", Number(st.strength[key]).toFixed(2));
    const lab = el("label", "", label + " "); lab.appendChild(val);
    const r = el("input"); r.type = "range"; r.min = min; r.max = max; r.step = step; r.value = st.strength[key];
    r.oninput = () => { st.strength[key] = +r.value; val.textContent = (+r.value).toFixed(2); };
    row.append(lab, r); if (hint) row.appendChild(el("span", "ig-mp-hint", hint));
    return row;
  }
  function refsBox(required) {
    const wrap = el("div");
    wrap.appendChild(el("div", "ig-mp-hint", required ? "Reference pictures guide the new picture (at least one). Up to " + maxRefs() + " for this model." : "Optional extra pictures the edit can use (for example a face or a style). Up to " + maxRefs() + "."));
    const list = el("div", "ig-mp-refs");
    st.refs.forEach((u, i) => { const d = el("div", "ig-mp-ref"); const im = el("img"); im.src = u; im.alt = "Reference " + (i + 1); const x = el("button", "", "✕"); x.type = "button"; x.title = "Take it out"; x.onclick = () => { st.refs.splice(i, 1); drawPanel(); }; d.append(im, x); list.appendChild(d); });
    wrap.appendChild(list);
    const drop = el("div", "ig-mp-drop", st.refs.length >= maxRefs() ? "The most this model takes" : "Add a reference picture: drop it here or choose a file");
    if (st.refs.length < maxRefs()) {
      const inp = el("input"); inp.type = "file"; inp.accept = "image/*"; inp.multiple = true; inp.setAttribute("aria-label", "Reference pictures");
      inp.onchange = async () => { for (const f of Array.from(inp.files)) { if (st.refs.length < maxRefs()) st.refs.push(await fileToUrl(f)); } drawPanel(); };
      drop.appendChild(inp);
      drop.addEventListener("dragover", (e) => { e.preventDefault(); drop.classList.add("over"); });
      drop.addEventListener("dragleave", () => drop.classList.remove("over"));
      drop.addEventListener("drop", async (e) => { e.preventDefault(); for (const f of Array.from(e.dataTransfer.files).filter((x) => x.type.startsWith("image/"))) { if (st.refs.length < maxRefs()) st.refs.push(await fileToUrl(f)); } drawPanel(); });
    }
    wrap.appendChild(drop);
    return wrap;
  }
  function extendBox() {
    const wrap = el("div");
    const info = el("div", "ig-mp-hint");
    const sizeText = () => {
      if (!st.img) { info.textContent = "Choose the source picture first."; return; }
      const w = st.img.naturalWidth + st.ext.left + st.ext.right, h = st.img.naturalHeight + st.ext.top + st.ext.bottom;
      info.textContent = st.ext.top + st.ext.right + st.ext.bottom + st.ext.left === 0 ? "Set how many pixels to add on each side." : "New canvas: " + w + " × " + h + " px (rounded up to multiples of 16)" + (Math.max(w, h) > 2048 ? ". ⚠ Large: needs a lot of memory." : ".");
    };
    const row = el("div", "ig-mp-row");
    [["top", "Top"], ["right", "Right"], ["bottom", "Bottom"], ["left", "Left"]].forEach(([k, label]) => {
      const l = el("label", "", label + " "); const n = el("input"); n.type = "number"; n.min = 0; n.max = 2048; n.step = 16; n.value = st.ext[k];
      n.oninput = () => { st.ext[k] = Math.max(0, Math.min(2048, parseInt(n.value || "0", 10) || 0)); sizeText(); };
      l.appendChild(n); row.appendChild(l);
    });
    const quick = el("div", "ig-mp-row");
    const set = (t, r, b, l) => () => { st.ext = { top: t, right: r, bottom: b, left: l }; drawPanel(); };
    [["All +128", set(128, 128, 128, 128)], ["All +256", set(256, 256, 256, 256)], ["Wider +256", set(0, 256, 0, 256)], ["Taller +256", set(256, 0, 256, 0)], ["Right +256", set(0, 256, 0, 0)], ["Reset", set(0, 0, 0, 0)]].forEach(([label, fn]) => { const b = el("button", "ig-mp-btn", label); b.type = "button"; b.onclick = fn; quick.appendChild(b); });
    wrap.append(row, quick, info); sizeText();
    return wrap;
  }
  function upscaleBox() {
    const wrap = el("div");
    const row = el("div", "ig-mp-row"); row.appendChild(el("span", "", "Factor"));
    [1.5, 2, 3, 4].forEach((f) => { const b = el("button", "ig-mp-btn", "×" + f); b.type = "button"; b.setAttribute("aria-pressed", String(st.factor === f)); b.onclick = () => { st.factor = f; drawPanel(); }; row.appendChild(b); });
    const models = (st.caps && Array.isArray(st.caps.upscale_models)) ? st.caps.upscale_models : [];
    const sel = el("select", "ig-select"); sel.setAttribute("aria-label", "Upscaler");
    const o0 = el("option", "", "Lanczos (no model)"); o0.value = ""; sel.appendChild(o0);
    models.forEach((m) => { const o = el("option", "", (m.label || m.id) + (m.scale ? " (×" + m.scale + ")" : "")); o.value = m.id; sel.appendChild(o); });
    sel.value = st.upModel; sel.onchange = () => { st.upModel = sel.value; };
    row.appendChild(sel);
    wrap.appendChild(row);
    if (st.img) wrap.appendChild(el("div", "ig-mp-hint", "Result: about " + Math.round(st.img.naturalWidth * st.factor) + " × " + Math.round(st.img.naturalHeight * st.factor) + " px." + (Math.max(st.img.naturalWidth, st.img.naturalHeight) * st.factor > 4096 ? " ⚠ Over 4096 px on a side: it may not fit in memory." : "")));
    return wrap;
  }

  function drawPanel() {
    panel.replaceChildren();
    if (st.mode === "create") return;
    const box = el("div", "ig-mp");
    const m = MODES.find((x) => x[0] === st.mode);
    box.appendChild(el("div", "ig-mp-hint", m[2] + (st.mode === "edit" || st.mode === "inpaint" || st.mode === "transform" ? ". The prompt says what you want." : st.mode === "upscale" ? ". The prompt can stay empty." : ".")));
    box.appendChild(sourceBox());
    if (_igInitImageB64 && st.mode !== "inpaint") {
      const pv = el("img"); pv.src = _igInitImageB64; pv.alt = "Source picture"; pv.style.cssText = "max-height:150px;max-width:100%;border-radius:4px;border:1px solid var(--border);align-self:flex-start";
      box.appendChild(pv);
    }
    if (st.mode === "transform") box.appendChild(slider("Denoising", "transform", 0.05, 1, 0.05, "0 = copy the picture, 1 = ignore it"));
    if (st.mode === "inpaint") {
      box.appendChild(maskPainter());
      box.appendChild(slider("Strength", "inpaint", 0.05, 1, 0.05, "how much the painted part changes"));
      const o = el("div", "ig-mp-row");
      const bl = el("label", "", "Edge blur "); const bn = el("input"); bn.type = "number"; bn.min = 0; bn.max = 64; bn.value = st.blur; bn.oninput = () => { st.blur = Math.max(0, Math.min(64, +bn.value || 0)); }; bl.appendChild(bn);
      const ol = el("label", "", ""); const oc = el("input"); oc.type = "checkbox"; oc.checked = st.onlyMasked; oc.onchange = () => { st.onlyMasked = oc.checked; }; ol.append(oc, document.createTextNode(" Only the painted area (sharper detail)"));
      const pl = el("label", "", "Padding "); const pn = el("input"); pn.type = "number"; pn.min = 0; pn.max = 256; pn.value = st.padding; pn.oninput = () => { st.padding = Math.max(0, Math.min(256, +pn.value || 0)); }; pl.appendChild(pn);
      o.append(bl, ol, pl); box.appendChild(o);
    }
    if (st.mode === "extend") { box.appendChild(extendBox()); box.appendChild(slider("Strength", "extend", 0.3, 1, 0.05, "how freely the new margins are painted")); }
    if (st.mode === "upscale") { box.appendChild(upscaleBox()); box.appendChild(slider("Detail added", "upscale", 0.05, 0.8, 0.05, "low = faithful, high = the model invents more")); }
    if (st.mode === "edit") box.appendChild(refsBox(false));
    if (st.mode === "reference") box.appendChild(refsBox(true));
    panel.appendChild(box);
  }

  // ── the request ──
  const baseBuild = _igBuildBody;
  _igBuildBody = function (prompt) {
    const b = baseBuild(prompt);
    const ex = extras(); if (ex.detailer) { b.detailer_targets = ex.targets; b.detailer_denoise = ex.denoise; } if (ex.enhance) b.enhance_prompt = ex.enhance;
    if (st.mode === "create") {
      // plain Create is text-to-image; the older "Img2Img / Variation" section still works while it is open (the server reads a source picture without a mode as Transform)
      const old = document.getElementById("ig-i2i-section");
      if (!(old && old.open && _igInitImageB64)) { b.mode = "create"; b.init_image = ""; }
      return b;
    }
    b.mode = st.mode; b.init_image = _igInitImageB64 || ""; b.hiresfix = false; b.hireswidth = 0; b.hiresheight = 0;
    if (st.strength[st.mode] != null) b.init_strength = st.strength[st.mode];
    if (st.mode === "inpaint") { b.mask_image = maskPng(); b.mask_blur = st.blur; b.inpaint_only_masked = st.onlyMasked; b.inpaint_padding = st.padding; }
    if (st.mode === "extend") { b.extend_top = st.ext.top; b.extend_right = st.ext.right; b.extend_bottom = st.ext.bottom; b.extend_left = st.ext.left; }
    if (st.mode === "upscale") { b.upscale_factor = st.factor; b.upscale_model = st.upModel; }
    if (st.mode === "edit" || st.mode === "reference") b.reference_images = st.refs.join("\n");
    return b;
  };
  function problem() {
    if (st.mode === "create") return "";
    if (!_igInitImageB64) return "Choose the source picture first.";
    if (st.mode === "inpaint" && maskIsEmpty()) return "Paint the part of the picture to redraw first.";
    if (st.mode === "extend" && st.ext.top + st.ext.right + st.ext.bottom + st.ext.left === 0) return "Set how many pixels to add on at least one side.";
    if (st.mode === "reference" && !st.refs.length) return "Add at least one reference picture.";
    return "";
  }
  const baseGen = igGenerate;
  igGenerate = function () {
    const p = problem(); if (p) { alert(p); return; }
    const pr = document.getElementById("ig-prompt"); if (st.mode === "upscale" && pr && !pr.value.trim()) pr.value = "Upscale this picture, keep every detail";
    return baseGen.apply(this, arguments);
  };
  const baseBg = igStartBackgroundJob;
  igStartBackgroundJob = function () {
    const p = problem(); if (p) { alert(p); return; }
    const pr = document.getElementById("ig-prompt"); if (st.mode === "upscale" && pr && !pr.value.trim()) pr.value = "Upscale this picture, keep every detail";
    return baseBg.apply(this, arguments);
  };

  // a result card's "→ Img2Img": the picture becomes the source, and you pick what to do with it
  igSendToImg2Img = async function (url, ev) {
    try {
      const blob = await fetch(url).then((r) => r.blob());
      await setSource(await fileToUrl(blob));
    } catch (e) { alert("Could not load that picture: " + e.message); return; }
    document.querySelectorAll(".ig-mode-menu").forEach((m) => m.remove());
    const menu = el("div", "ig-mode-menu"); menu.setAttribute("role", "menu");
    MODES.filter((m) => m[0] !== "create").forEach(([id, label]) => { const b = el("button", "", label); b.type = "button"; b.onclick = () => { menu.remove(); setMode(id); host.scrollIntoView({ behavior: "smooth", block: "center" }); }; menu.appendChild(b); });
    const x = ev && ev.clientX != null ? ev.clientX : innerWidth / 2, y = ev && ev.clientY != null ? ev.clientY : innerHeight / 2;
    menu.style.left = Math.max(8, Math.min(x, innerWidth - 190)) + "px"; menu.style.top = Math.max(8, Math.min(y, innerHeight - 260)) + "px";
    document.body.appendChild(menu);
    setTimeout(() => document.addEventListener("click", function off(e) { if (!menu.contains(e.target)) { menu.remove(); document.removeEventListener("click", off); } }), 0);
  };

  // ── adding LoRAs: upload a file into Studio's folder, or name one on Hugging Face ──
  (function loraTools() {
    const addBtn = document.getElementById("ig-add-lora-btn");
    if (!addBtn) return;
    const row = el("div", "ig-mp-row"); row.style.marginTop = ".25rem";
    const up = el("button", "ig-mp-btn", "⬆ Upload LoRA file…"); up.type = "button"; up.title = "Put a .safetensors / .gguf LoRA into Unsloth Studio's folder";
    const hf = el("button", "ig-mp-btn", "＋ Hugging Face id…"); hf.type = "button"; hf.title = "Use a LoRA from Hugging Face by its id (owner/name or owner/name:file.safetensors); Studio downloads it when it is first used";
    row.append(up, hf); addBtn.parentNode.insertBefore(row, addBtn.nextSibling);
    const putIn = (id, weight) => {
      let slot = _igLoras.find((l) => !l.name);
      if (!slot) { if (_igLoras.length >= 4) { alert("At most 4 LoRAs: remove one first."); return; } slot = { name: "", weight: "0.8" }; _igLoras.push(slot); }
      slot.name = id; if (weight != null) slot.weight = String(weight);
      igRenderLoras();
    };
    hf.onclick = () => {
      const id = (prompt("Hugging Face LoRA id\n\nowner/name  or  owner/name:file.safetensors", "") || "").trim();
      if (!id) return;
      if (!/^[\w.-]+\/[\w.-]+(:[\w./-]+)?$/.test(id)) { alert("That does not look like a Hugging Face id (owner/name)."); return; }
      putIn(id, null);
    };
    up.onclick = () => {
      const meta = window._igLoraMeta || {};
      if (meta.upload && meta.upload.enabled === false) {
        alert("Uploading LoRAs needs Studio's LoRA folder to be shared with this server.\n\nMount Studio's loras/diffusion folder into the nd-world container and set UNSLOTH_LORA_DIR to where it appears there (for example /studio-loras), then restart nd-world. You can add a LoRA by its Hugging Face id in the meantime.");
        return;
      }
      const input = el("input"); input.type = "file"; input.accept = ".safetensors,.gguf";
      input.onchange = () => { if (input.files[0]) uploadDialog(input.files[0], meta); };
      input.click();
    };
    function uploadDialog(file, meta) {
      const back = el("div", "ig-mp-back"); back.style.cssText = "position:fixed;inset:0;z-index:100050;background:rgba(0,0,0,.6);display:flex;align-items:center;justify-content:center";
      const box = el("div", "ig-mp"); box.style.cssText = "width:min(26rem,94vw);background:var(--bg2);border:1px solid var(--neon)";
      box.appendChild(el("strong", "", "Upload LoRA: " + file.name + " (" + (file.size / 1048576).toFixed(1) + " MB)"));
      const fam = el("input"); fam.type = "text"; fam.value = meta.family || ""; fam.placeholder = "model family, e.g. krea-2 (optional)"; fam.maxLength = 40;
      const w = el("input"); w.type = "number"; w.min = 0; w.max = 2; w.step = 0.05; w.value = 0.8;
      const l1 = el("label", "ig-mp-hint", "Compatible family (so Studio lists it only for matching models) "); l1.appendChild(fam);
      const l2 = el("label", "ig-mp-hint", "Default strength "); l2.appendChild(w);
      const status = el("div", "ig-mp-hint", "");
      const row = el("div", "ig-mp-row"); row.style.justifyContent = "flex-end";
      const cancel = el("button", "ig-mp-btn", "Cancel"); cancel.type = "button"; cancel.onclick = () => back.remove();
      const go = el("button", "ig-mp-btn", "Upload"); go.type = "button";
      go.onclick = async () => {
        go.disabled = true; cancel.disabled = true;
        try {
          const d = await ndChunkedUpload(file, {
            directUrl: "/api/ai/imagegen/loras/upload/direct", chunkUrl: "/api/ai/imagegen/loras/upload/chunk", completeUrl: "/api/ai/imagegen/loras/upload/complete",
            extraFields: { family: fam.value.trim(), weight_default: w.value },
            onProgress: (p) => { status.textContent = p.phase === "upload" ? "Uploading… " + p.percent + "%" : "Placing it in Studio's folder…"; },
          });
          status.textContent = "Done: " + (d.file || file.name);
          await igLoadLoras();
          putIn(d.id, d.weight_default);
          setTimeout(() => back.remove(), 700);
        } catch (e) { status.textContent = "Could not upload: " + e.message; go.disabled = false; cancel.disabled = false; }
      };
      row.append(cancel, go);
      box.append(l1, l2, status, row); back.appendChild(box); document.body.appendChild(back);
    }
  })();

  // ── loading the model with Studio's own settings, and reapplying LoRAs (a reload only when the adapter set differs) ──
  (function loadSettings() {
    const addBtn = document.getElementById("ig-add-lora-btn");
    if (!addBtn) return;
    const d = el("details", "ig-mp-load"); d.style.cssText = "margin-top:.4rem;font-size:.74rem";
    d.appendChild(el("summary", "", "Model load settings (advanced)"));
    const note = el("div", "", "Loading is heavy and shared: it replaces what Studio has loaded. Leave a setting on “Studio’s choice” unless you need it; Studio refuses what the model or GPU cannot do."); note.style.cssText = "color:var(--text-dim);margin:.2rem 0";
    d.appendChild(note);
    const fields = [
      ["model_kind", "Kind", ["", "gguf", "single_file", "pipeline"]], ["engine", "Engine", ["", "auto", "diffusers", "sd_cpp"]],
      ["memory_mode", "Memory", ["", "auto", "fast", "balanced", "low_vram"]], ["speed_mode", "Speed", ["", "off", "eager", "default", "max"]],
      ["transformer_quant", "Quantisation", ["", "auto", "none", "int8", "fp8", "nvfp4", "mxfp8"]],
      ["attention_backend", "Attention", ["", "auto", "native", "sdpa", "cudnn", "flash", "flash2", "flash3", "flash4", "sage", "xformers"]],
    ];
    const sels = {};
    const grid = el("div", ""); grid.style.cssText = "display:grid;grid-template-columns:repeat(auto-fill,minmax(150px,1fr));gap:.3rem";
    fields.forEach(([k, label, opts]) => {
      const w = el("label", "", label + " "); w.style.cssText = "display:flex;flex-direction:column;gap:.1rem";
      const sel = el("select", "ig-select"); opts.forEach((o) => { const op = el("option", "", o || "Studio’s choice"); op.value = o; sel.appendChild(op); });
      sels[k] = sel; w.appendChild(sel); grid.appendChild(w);
    });
    const off = el("label", ""); const offBox = el("input"); offBox.type = "checkbox"; off.append(offBox, " CPU offload (low-VRAM cards)"); grid.appendChild(off);
    d.appendChild(grid);
    const text = (ph) => { const i = el("input", "ig-input-num"); i.type = "text"; i.placeholder = ph; i.style.cssText = "width:100%;margin-top:.25rem"; return i; };
    const base = text("Companion repo for VAE/text encoders (optional)"), vae = text("Separate VAE file (optional)"), te = text("Text-encoder file(s), comma separated (optional)");
    d.append(base, vae, te);
    const row = el("div", "ig-mp-row"); row.style.marginTop = ".35rem";
    const load = el("button", "ig-mp-btn", "Load model with these settings"); load.type = "button";
    const re = el("button", "ig-mp-btn", "↻ Reapply LoRAs"); re.type = "button"; re.title = "Reload the model with the LoRAs above baked in — only if the loaded build carries a different set (weights alone change live)";
    const msg = el("div", ""); msg.style.cssText = "color:var(--text-dim);margin-top:.25rem";
    row.append(load, re); d.append(row, msg);
    addBtn.parentNode.insertBefore(d, addBtn.parentNode.querySelector(".ig-mp-row") ? addBtn.parentNode.querySelector(".ig-mp-row").nextSibling : addBtn.nextSibling);
    const opts = () => {
      const o = {};
      Object.entries(sels).forEach(([k, s]) => { if (s.value) o[k] = s.value; });
      if (offBox.checked) o.cpu_offload = true;
      if (base.value.trim()) o.base_repo = base.value.trim();
      if (vae.value.trim()) o.vae_file = vae.value.trim();
      const t = te.value.split(",").map((x) => x.trim()).filter(Boolean); if (t.length) o.text_encoder_file = t.length === 1 ? t[0] : t;
      return o;
    };
    const loras = () => (typeof _igLoras !== "undefined" ? _igLoras : []).filter((l) => (l.name || "").trim()).map((l) => ({ id: l.name.trim(), weight: parseFloat(l.weight) || 0 }));
    const progress = async () => {
      for (let i = 0; i < 400; i++) {
        await new Promise((r) => setTimeout(r, 2500));
        try {
          const r = await fetch("/api/ai/unsloth/image/status", { credentials: "same-origin" }); const j = await r.json();
          if (j.error) { msg.textContent = "⚠ " + (typeof j.error === "string" ? j.error : JSON.stringify(j.error)); return; }
          if (j.loaded) { msg.textContent = "✓ Loaded" + (j.baked_lora_specs && j.baked_lora_specs.length ? " with " + j.baked_lora_specs.map((x) => x.id).join(", ") : "") + "."; return; }
          msg.textContent = "⏳ Loading… (this can take minutes the first time: Studio may be downloading it)";
        } catch (e) { /* keep waiting */ }
      }
      msg.textContent = "Still loading — check Studio’s Models tab.";
    };
    const go = async (path, body, label) => {
      const repo = (document.getElementById("ig-model") || {}).value || "";
      if (!repo) { msg.textContent = "Pick the model above first."; return; }
      if (!confirm(label + "\n\nThis replaces what Studio has loaded and interrupts anything it is generating. Continue?")) return;
      msg.textContent = "⏳ Asking Studio…";
      try {
        const r = await fetch(path, { method: "POST", credentials: "same-origin", headers: { "Content-Type": "application/json" }, body: JSON.stringify(Object.assign({ repo_id: repo }, body)) });
        const j = await r.json().catch(() => ({}));
        if (!r.ok) { msg.textContent = "⚠ " + (j.detail || ("HTTP " + r.status)); return; }
        if (j.reloaded === false) { msg.textContent = "✓ " + j.reason; return; }
        progress();
      } catch (e) { msg.textContent = "⚠ " + e.message; }
    };
    load.onclick = () => go("/api/ai/unsloth/image/load", Object.assign(opts(), loras().length ? { loras: loras() } : {}), "Load " + ((document.getElementById("ig-model") || {}).value || "") + " with these settings?");
    re.onclick = () => go("/api/ai/unsloth/image/reapply", Object.assign(opts(), { loras: loras() }), "Reapply the LoRAs above (reload only if the loaded set differs)?");
  })();

  drawBar(); drawExtras();
  let saved = "create"; try { saved = localStorage.getItem("nd_ig_mode") || "create"; } catch (e) { /* ok */ }
  if (MODES.some((m) => m[0] === saved) && saved !== "create") { setMode(saved); } else setMode("create");
  if (_igInitImageB64) loadImage(_igInitImageB64).then((i) => { st.img = i; if (st.mode !== "create") drawPanel(); }).catch(() => {});
  loadCaps();
})();
