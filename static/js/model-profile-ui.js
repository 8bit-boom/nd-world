"use strict";
// Settings > System > Studio: the model profile panel (sampling in force, recommended / reset / off) and the profile's Studio load preset in the chat model
// memory panel (auto-suggested when the typed or loaded model matches; loading stays behind the panel's own confirm).
(function (root) {
  const SRC = { request: "this request", project: "this project", model: "this model's override", global: "your global setting", profile: "the profile" };

  // "temperature 1 (the profile) · top_k 40 (your global setting)"
  function effectiveText(effective) {
    const keys = ["temperature", "top_p", "top_k", "min_p"];
    const out = keys.filter((k) => effective && effective[k] && effective[k].value != null).map((k) => k + " " + effective[k].value + " (" + (SRC[effective[k].source] || effective[k].source) + ")");
    return out.length ? out.join(" · ") : "nothing set (the model's own defaults)";
  }

  // the sentence about a user setting that stops the recommendation from applying
  function conflictText(conflicts) {
    return (conflicts || []).map((c) => c.key + " is " + c.value + " from " + (SRC[c.source] || c.source) + ", the recommendation is " + c.recommended).join("; ");
  }

  // the estimate as one honest line
  function estimateText(e) {
    if (!e) return "";
    return "Rough estimate (not a measurement): about " + e.gpu_weights_gb + " GB of weights on the GPU, " + e.cpu_weights_gb + " GB on the CPU (" + e.n_cpu_moe + " of " + e.moe_layers + " expert layers" + (e.moe_layers_from === "assumed" ? ", layer count assumed until Studio reports it" : "") + "); "
      + e.headroom_gb + " GB left for the context cache and buffers, which this page cannot size. " + (e.warnings || []).join(" ");
  }

  const api = { effectiveText, conflictText, estimateText };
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
      + '<div class="mp-dim">In force now: ' + esc(effectiveText(d.effective)) + "</div>"
      + (d.conflicts && d.conflicts.length ? '<div class="mp-warn">Your own setting wins over the recommendation: ' + esc(conflictText(d.conflicts)) + ". “Use recommended” stores the recommendation for this model.</div>" : "")
      + '<div class="mp-dim">Reasoning: ' + (p.effort_only ? "set by the effort level alone" : "on/off switch") + "; comes back as " + esc(p.reasoning_field) + (p.none_supported ? "; effort none is used for short and structured steps" : "") + ".</div>"
      + "<ul>" + p.quirks.map((q) => "<li>" + esc(q) + "</li>").join("") + "</ul>"
      + '<div class="mp-dim">Sources: ' + p.sources.map(esc).join("; ") + ". See docs/MODEL_PROFILES.md for what is verified and what is assumed.</div>"
      + '<div style="margin-top:.3rem;display:flex;gap:.4rem;flex-wrap:wrap"><button type="button" class="btn-secondary" data-mp="recommended">Use recommended</button><button type="button" class="btn-secondary" data-mp="reset">Reset</button>'
      + '<button type="button" class="btn-secondary" data-mp="' + (d.off ? "on" : "off") + '">' + (d.off ? "Switch profile on" : "Switch profile off") + "</button></div>";
    [].forEach.call(box.querySelectorAll("[data-mp]"), (b) => b.addEventListener("click", async () => {
      try { await act(model, b.getAttribute("data-mp")); } catch (e) { box.insertAdjacentHTML("beforeend", '<div class="mp-warn">⚠ ' + esc(e.message) + "</div>"); return; }
      drawPanel(); suggest();
    }));
  }

  // ── the load preset ──
  let last = null;
  function num(id) { const v = $(id).value; return v === "" ? undefined : Number(v); }
  async function suggest() {
    const box = $("cl-profile-box"); if (!box) return;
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
  // the estimate for what is typed in the fields now
  async function recheck() {
    if (!last) return;
    const n = $("cl-moe").value === "" ? 0 : Number($("cl-moe").value);
    const d = await getProfile(last.model, "n_cpu_moe=" + n);
    if (d && d.estimate) $("cl-profile-est").textContent = estimateText(d.estimate);
  }

  function init() {
    if (!$("mp-card") && !$("cl-profile-preset")) return;
    if ($("mp-card")) { $("mp-card").addEventListener("toggle", () => { if ($("mp-card").open) drawPanel(); }); $("mp-model").addEventListener("change", drawPanel); }
    if ($("cl-profile-preset")) {
      $("cl-profile-preset").addEventListener("click", fill);
      $("cl-repo").addEventListener("change", suggest);
      $("cl-moe").addEventListener("change", recheck);
      $("cl-card").addEventListener("toggle", () => { if ($("cl-card").open) suggest(); });
    }
  }
  if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", init); else init();
})(typeof window !== "undefined" ? window : globalThis);
