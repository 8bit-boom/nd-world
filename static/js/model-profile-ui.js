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
    if (e.kind === "dense") {
      return "Rough estimate (not a measurement): about " + e.gpu_weights_gb + " GB of weights on the GPU (" + e.gpu_layers + " of " + e.layers + " layers), " + e.cpu_weights_gb + " GB on the CPU, "
        + e.kv_gb + " GB of context cache (computed from the model's layout), about " + e.other_gb + " GB of buffers (a guess); " + e.headroom_gb + " GB left. " + warn;
    }
    return "Rough estimate (not a measurement): about " + e.gpu_weights_gb + " GB of weights on the GPU, " + e.cpu_weights_gb + " GB on the CPU (" + e.n_cpu_moe + " of " + e.moe_layers + " expert layers" + (e.moe_layers_from === "assumed" ? ", layer count assumed until Studio reports it" : "") + "); "
      + e.headroom_gb + " GB left for the context cache and buffers, which this page cannot size. " + warn;
  }

  const api = { effectiveText, conflictText, estimateText, shortStepsText, effortListText };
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
    if (!d || !d.profile) { box.innerHTML = '<div class="mp-dim">' + (model ? "No profile for " + esc(model) + ": its requests are sent as before." : "Name a model to see its profile.") + "</div>"; return; }
    const p = d.profile;
    box.innerHTML = "<div><b>" + esc(p.name) + "</b>" + (d.off ? " <i>(switched off)</i>" : "") + "</div>"
      + '<div class="mp-dim">In force now: ' + esc(effectiveText(d.effective)) + (d.off ? "" : " (the profile beats the values in Settings; a Workbench project's own values beat the profile)") + ".</div>"
      + (d.conflicts && d.conflicts.length ? '<div class="mp-warn">' + d.conflicts.map((c) => "⚠ " + esc(c.message || conflictText([c]))).join("<br>") + "</div>" : "")
      + '<div class="mp-dim">Reasoning: ' + (p.effort_only ? "set by the effort level alone" : p.thinking_switch ? "an on/off switch in the template, plus effort levels (" + esc((p.effort_levels || []).join(", ")) + ")" : "on/off switch") + (p.effort_only ? " (" + esc(effortListText(p)) + ")" : "") + "; comes back as " + esc(p.reasoning_field) + ". " + esc(shortStepsText(p, d.short_none)) + "</div>"
      + (d.short_none_available ? '<label class="mp-dim" style="display:block;margin:.25rem 0"><input type="checkbox" id="mp-short-none"' + (d.short_none ? " checked" : "") + "> Use no-thinking for short steps (experimental)</label>"
        + '<div class="mp-warn">One unverified report says Studio then leaks thinking into answers; nd-world strips a leaked reasoning block from saved answers and logs a warning, but leave this off unless you want to test it. Off by default.</div>' : "")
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
  function num(id) { const v = $(id).value; return v === "" ? undefined : Number(v); }
  async function suggest() {
    if (!$("cl-profile-preset")) return;
    let model = ($("cl-repo").value || "").trim();
    let layers = "";
    if (!model) {
      try { const f = await (await fetch("/api/ai/unsloth/chat/facts", { credentials: "same-origin" })).json(); model = f.active_model || ""; if (f.n_moe_layers) layers = "n_moe_layers=" + f.n_moe_layers; } catch (e) { /* none */ }
    }
    const d = model ? await getProfile(model, layers) : null;
    last = d && d.preset ? d : null;
    $("cl-profile-preset").style.display = last ? "" : "none";
    if (!last) { $("cl-profile-note").textContent = ""; return; }
    $("cl-profile-preset").textContent = "Preset: " + last.preset.label;
    $("cl-profile-note").innerHTML = "Suggested for " + esc(model) + ": " + last.preset.explain.map(esc).join("<br>") + '<br><i>' + esc(estimateText(last.preset.estimate)) + "</i>";
  }
  function fill() {
    if (!last) return;
    const s = last.preset.settings;
    if (!$("cl-repo").value.trim()) $("cl-repo").value = last.model;
    $("cl-variant").value = last.preset.gguf_variant || "";
    $("cl-ctx").value = s.max_seq_length; $("cl-kv").value = s.cache_type_kv; $("cl-par").value = s.n_parallel; $("cl-novis").checked = !!s.disable_vision;
    $("cl-mode").value = s.gpu_memory_mode || ""; $("cl-layers").value = s.gpu_layers != null ? s.gpu_layers : ""; $("cl-moe").value = s.n_cpu_moe != null ? s.n_cpu_moe : ""; $("cl-spec").value = s.speculative_type || "";
    recheck();
  }
  // the estimate for what is typed in the fields now (experts on CPU for a mixture-of-experts model, GPU layers + context + cache type for a dense one)
  async function recheck() {
    if (!last) return;
    const dense = last.preset && last.preset.estimate && last.preset.estimate.kind === "dense";
    const q = dense
      ? "gpu_layers=" + ($("cl-layers").value === "" ? (last.preset.estimate.layers || 0) : Number($("cl-layers").value)) + "&ctx=" + Number($("cl-ctx").value || 0) + "&kv=" + encodeURIComponent($("cl-kv").value || "f16") + "&vision=" + ($("cl-novis").checked ? 0 : 1)
      : "n_cpu_moe=" + ($("cl-moe").value === "" ? 0 : Number($("cl-moe").value));
    const d = await getProfile(last.model, q);
    if (d && d.estimate) $("cl-profile-est").textContent = estimateText(d.estimate);
  }

  function init() {
    if (!$("mp-card") && !$("cl-profile-preset")) return;
    if ($("mp-card")) { $("mp-card").addEventListener("toggle", () => { if ($("mp-card").open) drawPanel(); }); $("mp-model").addEventListener("change", drawPanel); }
    if ($("cl-profile-preset")) {
      $("cl-profile-preset").addEventListener("click", fill);
      $("cl-repo").addEventListener("change", suggest);
      ["cl-moe", "cl-layers", "cl-ctx", "cl-kv", "cl-novis"].forEach((id) => { if ($(id)) $(id).addEventListener("change", recheck); });
      $("cl-card").addEventListener("toggle", () => { if ($("cl-card").open) suggest(); });
    }
  }
  if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", init); else init();
})(typeof window !== "undefined" ? window : globalThis);
