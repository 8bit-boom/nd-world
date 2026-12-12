"use strict";
// The Workbench's Sampling control: the project's own temperature / top_p / top_k / min_p / repetition penalty / max output / seed, kept on the server
// (GET/POST /api/ai/projects/{id}/wb-settings), and the "run scripts, then let the model see the output" box that lives in the same store.
// Pure helpers first (shared with the node tests), then the page glue.
(function (root) {
  const FIELDS = [
    { key: "temperature", label: "Temperature", step: "0.05", min: 0, max: 2 },
    { key: "top_p", label: "Top P", step: "0.05", min: 0, max: 1 },
    { key: "top_k", label: "Top K", step: "1", min: 0 },
    { key: "min_p", label: "Min P", step: "0.01", min: 0, max: 1 },
    { key: "repeat_penalty", label: "Repetition penalty", step: "0.05", min: 0, max: 5 },
    { key: "num_predict", label: "Max output tokens", step: "1", min: 1 },
    { key: "seed", label: "Seed", step: "1", min: 0 },
  ];
  const SOURCES = { request: "this request", project: "this project", model: "the model's override in Settings", global: "your global AI setting", profile: "the model profile's recommendation" };
  const LABEL = {}; FIELDS.forEach((f) => { LABEL[f.key] = f.label; });

  // text fields -> the object the server wants: empty fields are left out (= the model default)
  function payload(values) {
    const out = {};
    FIELDS.forEach((f) => {
      const v = values && values[f.key] != null ? String(values[f.key]).trim() : "";
      if (v !== "") out[f.key] = v;
    });
    return out;
  }

  // a message for a value the server would refuse, or "" (the server checks again and answers 422 with the same words)
  function problem(values) {
    for (const f of FIELDS) {
      const raw = values && values[f.key] != null ? String(values[f.key]).trim() : "";
      if (raw === "") continue;
      const n = Number(raw);
      if (!isFinite(n)) return f.label + " must be a number";
      if (f.step === "1" && n % 1 !== 0) return f.label + " must be a whole number";
      if (n < f.min || (f.max != null && n > f.max)) return f.label + " must be between " + f.min + " and " + (f.max != null ? f.max : "a larger number");
    }
    return "";
  }

  // the server's effective values as rows: [label, value, "from <layer>"]
  function rows(effective) {
    const out = [];
    FIELDS.forEach((f) => {
      const e = effective && effective[f.key];
      if (e && e.value != null) out.push({ key: f.key, label: f.label, value: e.value, source: e.source, from: SOURCES[e.source] || e.source });
    });
    return out;
  }

  function summary(effective) {
    const r = rows(effective);
    return r.length ? r.map((x) => x.label + " " + x.value + " (" + x.from + ")").join(" · ") : "the model's own defaults";
  }

  // the server's notices (a Settings value the profile replaces, a profile value this project replaces) as plain lines
  function noticeLines(notices) {
    return (notices || []).map((n) => n.message || ((LABEL[n.key] || n.key) + " " + n.value + " (" + (SOURCES[n.source] || n.source) + ") is replaced by " + (SOURCES[n.by] || n.by) + " (" + n.by_value + ")"));
  }

  const api = { FIELDS, payload, problem, rows, summary, noticeLines };
  if (typeof module !== "undefined" && module.exports) module.exports = api;
  root.wbSampling = api;

  // ── the page ────────────────────────────────────────────────────────────────
  if (typeof document === "undefined") return;
  const $ = (id) => document.getElementById(id);
  let projectId = 0;

  function url() { return "/api/ai/projects/" + projectId + "/wb-settings"; }
  function thinkOn() { const b = document.querySelector("#wb-think-seg [aria-pressed='true']"); return !!b && b.getAttribute("data-think") !== "off"; }

  function show(d) {
    const s = d.settings || {};
    FIELDS.forEach((f) => {
      const inp = $("wb-s-" + f.key); if (!inp) return;
      inp.value = s.sampling && s.sampling[f.key] != null ? s.sampling[f.key] : "";
      const e = d.effective && d.effective[f.key];
      inp.placeholder = e && e.value != null ? String(e.value) + " (" + (SOURCES[e.source] || e.source) + ")" : "model default";
    });
    if ($("wb-script-followup")) $("wb-script-followup").checked = s.script_followup !== false;
    $("wb-s-sum").textContent = (d.profile ? "Profile: " + d.profile.name + (d.profile.off ? " (off)" : "") + ". " : "") + "In use: " + summary(d.effective);
    if ($("wb-s-notes")) $("wb-s-notes").textContent = noticeLines(d.notices).join("\n");
    $("wb-s-rec").style.display = d.recommended ? "" : "none";
    $("wb-s-rec").textContent = d.profile ? (d.profile.off ? "Use recommended for " + d.profile.name + " (stores its values here)" : "Use the profile's values for " + d.profile.name) : "Use recommended";
    $("wb-s-msg").textContent = "";
  }

  async function call(method, body) {
    const r = await fetch(url() + (method === "GET" ? "?think=" + (thinkOn() ? 1 : 0) : ""), { method, credentials: "same-origin", headers: { "Content-Type": "application/json" }, body: body ? JSON.stringify(body) : undefined });
    const d = await r.json().catch(() => ({}));
    if (!r.ok) throw new Error(d.detail || ("HTTP " + r.status));
    return d;
  }

  async function load(id) {
    projectId = id;
    if (!$("wb-sampling") || !id) return;
    try { show(await call("GET")); } catch (e) { $("wb-s-msg").textContent = "⚠ " + e.message; }
  }

  async function save(extra) {
    const vals = {}; FIELDS.forEach((f) => { vals[f.key] = $("wb-s-" + f.key).value; });
    const msg = $("wb-s-msg");
    const p = problem(vals);
    if (!extra && p) { msg.textContent = "⚠ " + p; return; }
    try { show(await call("POST", Object.assign({ think: thinkOn() }, extra || { sampling: payload(vals) }))); msg.textContent = "Saved for this project."; } catch (e) { msg.textContent = "⚠ " + e.message; }
  }

  function init() {
    if (!$("wb-sampling")) return;
    $("wb-s-save").addEventListener("click", () => save());
    $("wb-s-rec").addEventListener("click", () => save({ action: "recommended" }));
    $("wb-s-reset").addEventListener("click", () => save({ action: "reset" }));
    if ($("wb-script-followup")) $("wb-script-followup").addEventListener("change", async (e) => {
      try { await call("POST", { script_followup: e.target.checked }); } catch (err) { $("wb-s-msg").textContent = "⚠ " + err.message; e.target.checked = !e.target.checked; }
    });
    root.wbSamplingLoad = load;
  }
  if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", init); else init();
})(typeof window !== "undefined" ? window : globalThis);
