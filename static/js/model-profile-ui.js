"use strict";
// Settings > System > Studio: the model profile panel (sampling in force, which Settings values it overrides, reset / off / the no-thinking switch) and the profile's
// Studio load preset in the chat model memory panel (auto-suggested when the typed or loaded model matches; loading stays behind the panel's own confirm).
(function (root) {
  const SRC = { request: "this request", project: "this project", model: "this model's override in Settings", global: "your global setting", profile: "the profile" };

  // "temperature 1 (the profile) · top_k 40 (your global setting)"
  function effectiveText(effective) {
    const keys = ["temperature", "top_p", "top_k", "min_p", "presence_penalty"];
    const out = keys.filter((k) => effective && effective[k] && effective[k].value != null).map((k) => k + " " + effective[k].value + " (" + (SRC[effective[k].source] || effective[k].source) + ")");
    return out.length ? out.join(" · ") : "nothing set (the model's own defaults)";
  }

  // the sentences about Settings values the profile replaces (the server words each; this falls back to the plain form)
  function conflictText(conflicts) {
    return (conflicts || []).map((c) => c.message || (c.key + " " + c.value + " (" + (SRC[c.source] || c.source) + ") is overridden by the model profile (" + c.recommended + ") \u2014 switch the profile off to use this")).join("; ");
  }

  // what "short steps" use on this model: one honest line for the panel
  function shortStepsText(p, shortNone) {
    if (!p) return "";
    if (p.thinking_switch) return "Short and structured steps run with thinking switched off (the template's own switch); effort none is never sent.";
    if (p.none_supported) {
      return shortNone ? "Short and structured steps use effort none (experimental switch ON)."
        : "Short and structured steps use the lowest effort level (" + ((p.effort_levels || [])[0] || "the model's lowest") + "); effort none is never sent unless you switch it on below.";
    }
    return "";
  }

  // (LM-24) what the meter has measured for this model, or nothing to say yet; `t` translates the fixed words
  function measuredText(m, t) {
    const tr = t || ((s) => s);
    const parts = [];
    if (m && m.answer != null) parts.push(tr("writing {n}").replace("{n}", m.answer));
    if (m && m.prompt != null) parts.push(tr("reading {n}").replace("{n}", m.prompt));
    return parts.length ? tr("Measured here since nd-world started, tokens a second:") + " " + parts.join(", ") + "." : "";
  }

  // the model's effort list as the pickers show it: Studio-style names, Off first, and what Off and the top two levels really mean
  function effortListText(p) {
    const E = (typeof window !== "undefined" && window.NdEffort) || (typeof require !== "undefined" ? require("./effort-levels.js") : null);
    const lv = p && p.effort_levels || [];
    if (p && p.thinking_switch && !lv.length) return "Off or on (this model's thinking has no levels).";
    if (!E || !lv.length) return "";
    const same = p.effort_only && lv.indexOf("xhigh") >= 0 && lv.indexOf("max") >= 0;
    const ctx = { off_sends: p.effort_only ? lv[0] : null, same_strength: same ? ["xhigh", "max"] : [] };
    return E.normalize(lv).map(E.label).join(", ") + ". " + E.hint("off", ctx) + (same ? " " + E.hint("max", ctx) : "");
  }

  // the estimate as one honest line
  function estimateText(e) {
    if (!e) return "";
    const warn = (e.warnings || []).join(" ");
    if (e.kind === "auto") {
      return "Rough estimate (not a measurement): " + e.file_gb + " GB of weights, " + (e.kv_gb == null ? "a context cache of unknown size" : e.kv_gb + " GB of context cache")
        + (e.mmproj_gb ? ", " + e.mmproj_gb + " GB for pictures" : "") + " against about " + e.room_gb + " GB of room on the card"
        + (e.expert_share_on_gpu != null && e.expert_share_on_gpu < 1 ? "; about " + Math.round(e.expert_share_on_gpu * 100) + " % of the experts stay on the GPU. " : "; " + e.headroom_gb + " GB left. ") + warn;
    }
    if (e.kind === "dense") {
      return "Rough estimate (not a measurement): about " + e.gpu_weights_gb + " GB of weights on the GPU (" + e.gpu_layers + " of " + e.layers + " layers), " + e.cpu_weights_gb + " GB on the CPU, "
        + e.kv_gb + " GB of context cache (computed from the model's layout), about " + e.other_gb + " GB of buffers (a guess); " + e.headroom_gb + " GB left. " + warn;
    }
    return "Rough estimate (not a measurement): about " + e.gpu_weights_gb + " GB of weights on the GPU, " + e.cpu_weights_gb + " GB on the CPU (" + e.n_cpu_moe + " of " + e.moe_layers + " expert layers" + (e.moe_layers_from === "assumed" ? ", layer count assumed until Studio reports it" : "") + "); "
      + e.headroom_gb + " GB left for the context cache and buffers, which this page cannot size. " + warn;
  }

  // the fields of a preset with the user's saved settings laid over them (they win); saved placement replaces the preset's as a whole
  function applySaved(settings, saved) {
    const s = Object.assign({}, settings);
    if (saved && saved.placement) { delete s.gpu_memory_mode; delete s.gpu_layers; delete s.n_cpu_moe; }
    return Object.assign(s, (saved && saved.settings) || {});
  }

  // what to say about it: what was kept, or that it could not be checked
  function savedNote(saved) {
    const own = (saved && saved.settings) || {}, from = (saved && saved.sources) || {};
    const WHERE = { studio: "saved in Studio", "nd-world": "your Unsloth context window setting" };
    const kept = Object.keys(own).map((k) => k + " " + own[k] + " (" + (WHERE[from[k]] || "saved") + ")");
    if (saved && saved.placement) kept.push("placement as you saved it in Studio");
    const out = [];
    if (!saved || !saved.checked) out.push("Your saved settings in Studio could not be read, so the preset's values would replace them: check the fields before you load.");
    if (kept.length) out.push("Kept your own settings instead of the preset's: " + kept.join(", ") + ". Change a field if you want the preset's value.");
    return out.join(" ");
  }

  // saved settings without the keys a generic preset button exists to set (`keys`): the button's own values stay
  function withoutOwn(saved, keys) {
    if (!saved || !keys || !keys.length) return saved;
    const settings = Object.assign({}, saved.settings);
    keys.forEach((k) => { delete settings[k]; });
    return Object.assign({}, saved, { settings, placement: keys.indexOf("gpu_memory_mode") >= 0 ? false : saved.placement });
  }

  const api = { measuredText, effectiveText, conflictText, estimateText, shortStepsText, effortListText, applySaved, savedNote, withoutOwn };
  if (typeof module !== "undefined" && module.exports) module.exports = api;
  root.ndProfileUi = api;
  if (typeof document === "undefined") return;
  const $ = (id) => document.getElementById(id);
  const esc = (t) => String(t).replace(/[&<>"]/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;" }[c]));

  async function getProfile(model, extra) {
    const q = "model=" + encodeURIComponent(model || "") + (extra ? "&" + extra : "");
    const r = await fetch("/api/ai/unsloth/profile?" + q, { credentials: "same-origin" });
    return r.ok ? r.json() : null;
  }
  async function act(model, action) {
    const r = await fetch("/api/ai/unsloth/profile", { method: "POST", credentials: "same-origin", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ model, action }) });
    const d = await r.json().catch(() => ({}));
    if (!r.ok) throw new Error(d.detail || ("HTTP " + r.status));
    return d;
  }

  // ── the profile panel ──
  async function drawPanel() {
    const box = $("mp-body"); if (!box) return;
    const model = ($("mp-model").value || "").trim() || ($("llm-model") ? $("llm-model").value.trim() : "");
    $("mp-model").value = model;
    const d = model ? await getProfile(model) : null;
    const speed = measuredText(d && d.measured, root.ndI18n && root.ndI18n.t), speedLine = speed ? '<div class="mp-dim" id="mp-speed">' + esc(speed) + "</div>" : "";
    if (!d || !d.profile) { box.innerHTML = '<div class="mp-dim">' + (model ? "No profile for " + esc(model) + ": its requests are sent as before." : "Name a model to see its profile.") + "</div>" + speedLine; return; }
    const p = d.profile;
    box.innerHTML = "<div><b>" + esc(p.name) + "</b>" + (d.off ? " <i>(switched off)</i>" : "") + "</div>"
      + '<div class="mp-dim">In force now: ' + esc(effectiveText(d.effective)) + (d.off ? "" : " (the profile beats the values in Settings; a Workbench project's own values beat the profile)") + ".</div>"
      + (d.conflicts && d.conflicts.length ? '<div class="mp-warn">' + d.conflicts.map((c) => "⚠ " + esc(c.message || conflictText([c]))).join("<br>") + "</div>" : "")
      + '<div class="mp-dim">Reasoning: ' + (p.effort_only ? "set by the effort level alone" : p.thinking_switch ? "an on/off switch in the template, plus effort levels (" + esc((p.effort_levels || []).join(", ")) + ")" : "on/off switch") + (p.effort_only ? " (" + esc(effortListText(p)) + ")" : "") + "; comes back as " + esc(p.reasoning_field) + ". " + esc(shortStepsText(p, d.short_none)) + "</div>"
      + (d.short_none_available ? '<label class="mp-dim" style="display:block;margin:.25rem 0"><input type="checkbox" id="mp-short-none"' + (d.short_none ? " checked" : "") + "> Use no-thinking for short steps (experimental)</label>"
        + '<div class="mp-warn">One unverified report says Studio then leaks thinking into answers; nd-world strips a leaked reasoning block from saved answers and logs a warning, but leave this off unless you want to test it. Off by default.</div>' : "")
      + speedLine
      + "<ul>" + p.quirks.map((q) => "<li>" + esc(q) + "</li>").join("") + "</ul>"
      + '<div class="mp-dim">Sources: ' + p.sources.map(esc).join("; ") + ". See docs/MODEL_PROFILES.md for what is verified and what is assumed.</div>"
      + '<div style="margin-top:.3rem;display:flex;gap:.4rem;flex-wrap:wrap">'
      + (d.off ? '<button type="button" class="btn-secondary" data-mp="recommended" title="Make the profile apply again: its values then replace the sampling values in Settings">Use recommended (switch profile on)</button>'
        : '<button type="button" class="btn-secondary" data-mp="off" title="Stop using the profile for this model: the values in Settings apply again">Switch profile off</button>')
      + '<button type="button" class="btn-secondary" data-mp="reset" title="Remove this model\'s own sampling values from Settings and switch the profile on">Clear this model\'s own sampling values</button></div>';
    const sn = box.querySelector("#mp-short-none");
    if (sn) sn.addEventListener("change", async () => {
      try { await act(model, sn.checked ? "short_none_on" : "short_none_off"); } catch (e) { box.insertAdjacentHTML("beforeend", '<div class="mp-warn">⚠ ' + esc(e.message) + "</div>"); }
      drawPanel();
    });
    [].forEach.call(box.querySelectorAll("[data-mp]"), (b) => b.addEventListener("click", async () => {
      try { await act(model, b.getAttribute("data-mp")); } catch (e) { box.insertAdjacentHTML("beforeend", '<div class="mp-warn">⚠ ' + esc(e.message) + "</div>"); return; }
      drawPanel(); suggest();
    }));
  }

  // ── the load preset ──
  let last = null;
  // the keys the generic preset button just pressed sets itself, which saved settings must not replace
  let generic = [];
  // the values a preset or the saved settings of one model put into fields: taken back when the model changes, unless typed over since
  const FIELD_IDS = { max_seq_length: "cl-ctx", cache_type_kv: "cl-kv", n_parallel: "cl-par", disable_vision: "cl-novis", gpu_memory_mode: "cl-mode", gpu_layers: "cl-layers",
    n_cpu_moe: "cl-moe", speculative_type: "cl-spec", reasoning_budget: "cl-rb", reasoning_budget_message: "cl-rbm", gguf_variant: "cl-variant" };
  let owned = {}, ownedBy = "";
  const read = (id) => (id === "cl-novis" ? $(id).checked : $(id).value);
  const write = (id, v) => { if (id === "cl-novis") $(id).checked = v; else if (id === "cl-kv" || id === "cl-mode" || id === "cl-spec") setSelect(id, v); else $(id).value = v; };
  const snapshot = () => { const out = {}; Object.values(FIELD_IDS).forEach((id) => { out[id] = read(id); }); return out; };
  function claim(keys, before) {
    ownedBy = $("cl-repo").value.trim();
    new Set(keys).forEach((k) => {
      const id = FIELD_IDS[k]; if (!id) return;
      // the value from before the first fill is kept, unless the field was changed by hand or by a button since
      owned[id] = { value: read(id), before: owned[id] && owned[id].value === before[id] ? owned[id].before : before[id] };
    });
  }
  function release() {
    if ($("cl-repo").value.trim() === ownedBy) return;
    Object.keys(owned).forEach((id) => { if (read(id) === owned[id].value) write(id, owned[id].before); });
    owned = {};
    $("cl-profile-saved").textContent = ""; $("cl-profile-est").textContent = "";
  }
  function num(id) { const v = $(id).value; return v === "" ? undefined : Number(v); }
  // the preset whose values are in the fields (its estimate kind decides how typed changes are re-estimated)
  let shown = null;
  const button = (cls, x, onClick) => {
    const el = document.createElement("button");
    el.type = "button"; el.className = "btn-secondary " + cls; el.textContent = "Preset: " + x.label;
    el.title = "Fills the fields below. Nothing loads until you press Load.";
    el.addEventListener("click", onClick);
    return el;
  };
  const noteOf = (model, x) => "Suggested for " + esc(model) + " \u2014 " + esc(x.label) + ": " + x.explain.map(esc).join("<br>") + "<br><i>" + esc(estimateText(x.estimate)) + "</i>";

  async function suggest() {
    if (!$("cl-profile-presets")) return;
    let model = ($("cl-repo").value || "").trim();
    let layers = "";
    if (!model) {
      try { const f = await (await fetch("/api/ai/unsloth/chat/facts", { credentials: "same-origin" })).json(); model = f.active_model || ""; if (f.n_moe_layers) layers = "n_moe_layers=" + f.n_moe_layers; } catch (e) { /* none */ }
    }
    const d = model ? await getProfile(model, layers) : null;
    last = d && (d.presets || d.advanced) ? d : null;
    shown = null;
    const box = $("cl-profile-presets"), adv = $("cl-profile-manual");
    box.textContent = ""; adv.textContent = ""; $("cl-profile-note").textContent = "";
    if (!last) return;
    (last.presets || []).forEach((x) => box.appendChild(button("cl-preset-auto", x, () => fill(x))));
    if (last.advanced) adv.appendChild(button("cl-preset-manual", last.advanced, () => fill(last.advanced)));
    if (last.preset) $("cl-profile-note").innerHTML = noteOf(model, last.preset);
  }

  function setSelect(id, value) {
    const sel = $(id);
    if (value && ![].some.call(sel.options, (o) => o.value === value)) sel.add(new Option(value, value));
    sel.value = value || "";
  }
  function setFields(s) {
    const set = (id, v) => { $(id).value = v == null ? "" : v; };
    set("cl-ctx", s.max_seq_length); setSelect("cl-kv", s.cache_type_kv); set("cl-par", s.n_parallel); $("cl-novis").checked = !!s.disable_vision;
    setSelect("cl-mode", s.gpu_memory_mode); set("cl-layers", s.gpu_layers); set("cl-moe", s.n_cpu_moe); setSelect("cl-spec", s.speculative_type); set("cl-rb", s.reasoning_budget); set("cl-rbm", s.reasoning_budget_message);
  }
  function fieldSettings() {
    const s = { max_seq_length: num("cl-ctx"), cache_type_kv: $("cl-kv").value || undefined, n_parallel: num("cl-par"), gpu_memory_mode: $("cl-mode").value || undefined,
      gpu_layers: num("cl-layers"), n_cpu_moe: num("cl-moe"), speculative_type: $("cl-spec").value || undefined, reasoning_budget: num("cl-rb"), reasoning_budget_message: $("cl-rbm").value.trim() || undefined };
    if ($("cl-novis").checked) s.disable_vision = true;
    return s;
  }
  // lay the user's saved settings for this model over the fields a preset has just filled, and let Studio fill the rest from them
  async function keepSaved(keys) {
    if (keys) generic = keys;
    const model = ($("cl-repo").value || "").trim(), go = $("cl-go");
    $("cl-saved").checked = true;
    if (!model) { $("cl-profile-saved").textContent = ""; go.disabled = false; return; }
    go.disabled = true;
    let saved = null;
    try {
      const r = await fetch("/api/ai/unsloth/chat/saved?model=" + encodeURIComponent(model) + "&variant=" + encodeURIComponent($("cl-variant").value.trim()), { credentials: "same-origin" });
      if (r.ok) saved = await r.json();
    } catch (e) { /* said below */ }
    // the model was changed while Studio was asked: the newer call answers for it
    if (($("cl-repo").value || "").trim() !== model) return;
    saved = withoutOwn(saved, generic);
    const before = snapshot();
    setFields(applySaved(fieldSettings(), saved));
    claim(Object.keys((saved && saved.settings) || {}).concat(saved && saved.placement ? ["gpu_memory_mode", "gpu_layers", "n_cpu_moe"] : []), before);
    $("cl-profile-saved").textContent = savedNote(saved);
    go.disabled = false;
  }
  api.keepSaved = keepSaved;

  async function fill(x) {
    if (!last) return;
    shown = x;
    generic = [];
    if (!$("cl-repo").value.trim()) $("cl-repo").value = last.model;
    release();
    const before = snapshot();
    $("cl-variant").value = x.gguf_variant || "";
    setFields(x.settings);
    claim(Object.keys(FIELD_IDS), before);
    $("cl-profile-note").innerHTML = noteOf(last.model, x);
    $("cl-profile-est").textContent = "";
    await keepSaved();
    recheck();
  }
  // the estimate for what is typed in the fields now: the whole file for an automatic preset, experts on CPU or GPU layers for a manual one
  async function recheck() {
    if (!last || !shown) return;
    const e = shown.estimate || {};
    const cache = "&ctx=" + Number($("cl-ctx").value || 0) + "&kv=" + encodeURIComponent($("cl-kv").value || "f16") + "&vision=" + ($("cl-novis").checked ? 0 : 1);
    const q = e.kind === "auto" ? "auto_variant=" + encodeURIComponent(shown.gguf_variant) + cache
      : e.kind === "dense" ? "gpu_layers=" + ($("cl-layers").value === "" ? (e.layers || 0) : Number($("cl-layers").value)) + cache
        : "n_cpu_moe=" + ($("cl-moe").value === "" ? 0 : Number($("cl-moe").value)) + cache;
    const d = await getProfile(last.model, q);
    if (d && d.estimate) $("cl-profile-est").textContent = estimateText(d.estimate);
  }

  function init() {
    if (!$("mp-card") && !$("cl-profile-presets")) return;
    if ($("mp-card")) { $("mp-card").addEventListener("toggle", () => { if ($("mp-card").open) drawPanel(); }); $("mp-model").addEventListener("change", drawPanel); }
    if ($("cl-profile-presets")) {
      // first: the values that belonged to the last model go, before anything is looked up for the new one
      $("cl-repo").addEventListener("change", release);
      $("cl-repo").addEventListener("change", suggest);
      // another model or file after a preset: look its saved settings up again
      ["cl-repo", "cl-variant"].forEach((id) => $(id).addEventListener("change", () => { if ($("cl-saved").checked) keepSaved(); }));
      ["cl-moe", "cl-layers", "cl-ctx", "cl-kv", "cl-novis"].forEach((id) => { if ($(id)) $(id).addEventListener("change", recheck); });
      $("cl-card").addEventListener("toggle", () => { if ($("cl-card").open) suggest(); });
    }
  }
  if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", init); else init();
})(typeof window !== "undefined" ? window : globalThis);
