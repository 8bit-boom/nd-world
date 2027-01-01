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
    { key: "presence_penalty", label: "Presence penalty", step: "0.05", min: -2, max: 2 },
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

  // short enough for a narrow box; the full source is in the box's tooltip
  const SHORT = { request: "request", project: "project", model: "override", global: "Settings", profile: "profile" };
  function placeholder(e) {
    return e && e.value != null ? String(e.value) + " · " + (SHORT[e.source] || e.source) : "default";
  }

  // which model is loaded and which profile that gives, as one or two plain sentences
  function modelLine(d) {
    const name = d.detected || d.model;
    if (!name) return "No AI model is set up (Settings → System).";
    const loaded = "Model: " + name + (d.model && d.model !== name ? " (loaded in Studio; Settings names " + d.model + ")" : "") + ". ";
    if (d.choice && d.choice !== "auto") return loaded + "Profile chosen by hand: " + (d.profile ? d.profile.name : d.choice) + "." + (d.automatic ? "" : " There is no automatic profile for this model.");
    if (d.profile) return loaded + "Profile: " + d.profile.name + (d.profile.off ? " (switched off in Settings)" : "") + ".";
    return loaded + "There is no profile for this model: values come from your Settings and the model's own defaults. Choose one below to use it anyway.";
  }

  function head(d) {
    if (d.profile) return "Profile: " + d.profile.name + (d.profile.off ? " (off)" : "") + ". ";
    return d.detected || d.model ? "No profile for " + (d.detected || d.model) + ". " : "";
  }

  const api = { FIELDS, payload, problem, rows, summary, noticeLines, placeholder, modelLine, head };
  if (typeof module !== "undefined" && module.exports) module.exports = api;
  root.wbSampling = api;

  // ── the page ────────────────────────────────────────────────────────────────
  if (typeof document === "undefined") return;
  const $ = (id) => document.getElementById(id);
  let projectId = 0, requestSeq = 0;

  function url() { return "/api/ai/projects/" + projectId + "/wb-settings"; }
  function thinkOn() { const b = document.querySelector("#wb-think-seg [aria-pressed='true']"); return !!b && b.getAttribute("data-think") !== "off"; }

  function show(d) {
    const s = d.settings || {};
    FIELDS.forEach((f) => {
      const inp = $("wb-s-" + f.key); if (!inp) return;
      inp.value = s.sampling && s.sampling[f.key] != null ? s.sampling[f.key] : "";
      const e = d.effective && d.effective[f.key];
      inp.placeholder = placeholder(e);
      inp.title = e && e.value != null ? "In use: " + e.value + " (" + (SOURCES[e.source] || e.source) + ")" : "The model's own default";
    });
    if ($("wb-script-followup")) $("wb-script-followup").checked = s.script_followup !== false;
    // the same store also keeps how far the AI may ask and how many answers it may offer (ask_mode, max_asks, variants, inline_variants)
    if ($("wb-ask-mode")) $("wb-ask-mode").value = ["never", "when_needed", "creation", "assume"].indexOf(s.ask_mode) >= 0 ? s.ask_mode : "when_needed";
    if ($("wb-ask-rounds")) $("wb-ask-rounds").value = s.max_asks == null ? "" : s.max_asks;
    if ($("wb-prefs")) $("wb-prefs").value = (s.prefs || []).join("\n");
    prefsList();
    if ($("wb-variants-count")) $("wb-variants-count").value = s.variants == null ? "" : s.variants;
    if ($("wb-inline-variants")) $("wb-inline-variants").checked = s.inline_variants !== false;
    if ($("wb-auto-compact")) { $("wb-auto-compact").checked = s.auto_compact !== false; $("wb-compact-at").value = s.compact_at == null ? "" : s.compact_at; $("wb-compact-keep").value = s.compact_keep == null ? "" : s.compact_keep; }
    $("wb-s-sum").textContent = head(d) + "In use: " + summary(d.effective);
    if ($("wb-s-model")) $("wb-s-model").textContent = modelLine(d);
    const sel = $("wb-s-profile");
    if (sel && d.profiles) {
      sel.textContent = "";
      const add = (value, text) => { const o = document.createElement("option"); o.value = value; o.textContent = text; sel.appendChild(o); };
      add("auto", "Automatic (" + (d.automatic || "no profile for this model") + ")");
      d.profiles.forEach((p) => add(p.id, p.name));
      sel.value = d.choice || "auto";
    }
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
    if (!$("wb-sampling") || !id) return false;
    const mine = ++requestSeq, p = projectId;
    try {
      const d = await call("GET");
      if (mine !== requestSeq || p !== projectId) return false;
      show(d);
      return true;
    } catch (e) {
      if (mine === requestSeq && p === projectId) $("wb-s-msg").textContent = "⚠ " + e.message;
      return false;
    }
  }

  async function save(extra) {
    const vals = {}; FIELDS.forEach((f) => { vals[f.key] = $("wb-s-" + f.key).value; });
    const msg = $("wb-s-msg");
    const p = problem(vals);
    if (!extra && p) { msg.textContent = "⚠ " + p; return; }
    const mine = ++requestSeq, savedPid = projectId;
    try {
      const d = await call("POST", Object.assign({ think: thinkOn() }, extra || { sampling: payload(vals) }));
      if (mine === requestSeq && savedPid === projectId) { show(d); msg.textContent = "Saved for this project."; }
    } catch (e) { if (mine === requestSeq && savedPid === projectId) msg.textContent = "⚠ " + e.message; }
  }

  function init() {
    if (!$("wb-sampling")) return;
    $("wb-s-save").addEventListener("click", () => save());
    $("wb-s-rec").addEventListener("click", () => save({ action: "recommended" }));
    $("wb-s-reset").addEventListener("click", () => save({ action: "reset" }));
    if ($("wb-s-profile")) $("wb-s-profile").addEventListener("change", (e) => save({ profile: e.target.value }));
    if ($("wb-script-followup")) $("wb-script-followup").addEventListener("change", async (e) => {
      try { await call("POST", { script_followup: e.target.checked }); } catch (err) { $("wb-s-msg").textContent = "⚠ " + err.message; e.target.checked = !e.target.checked; }
    });
    if ($("wb-ask-save")) $("wb-ask-save").addEventListener("click", saveAsk);
  }

  // (WB-39) the remembered choices as a list, each with a Delete: it edits the text box and saves
  function prefsList() {
    const box = $("wb-prefs-list"), area = $("wb-prefs");
    if (!box || !area) return;
    box.textContent = "";
    area.value.split("\n").map((l) => l.trim()).filter(Boolean).forEach((line) => {
      const row = document.createElement("div");
      row.className = "wb-prefs-row";
      const t = document.createElement("span"); t.textContent = line;
      const b = document.createElement("button");
      b.type = "button"; b.textContent = "Delete"; b.setAttribute("aria-label", "Delete the remembered choice: " + line);
      b.onclick = () => { area.value = area.value.split("\n").filter((l) => l.trim() !== line).join("\n"); prefsList(); saveAsk(); };
      row.append(t, b);
      box.appendChild(row);
    });
  }
  // the questions/variants block posts only its own keys, so it never rewrites the sampling fields
  async function saveAsk() {
    const msg = $("wb-ask-msg");
    const body = { ask_mode: $("wb-ask-mode").value, inline_variants: $("wb-inline-variants").checked };
    const rounds = $("wb-ask-rounds").value.trim(), builds = $("wb-variants-count").value.trim();
    if (rounds !== "" && (!/^\d$/.test(rounds) || +rounds > 3)) { msg.textContent = "⚠ Question rounds are 0 to 3."; return; }
    if (builds !== "" && (!/^\d$/.test(builds) || +builds < 1 || +builds > 4)) { msg.textContent = "⚠ Variants per answer are 1 to 4."; return; }
    if ($("wb-prefs")) body.prefs = $("wb-prefs").value.split("\n").map((l) => l.trim()).filter(Boolean);
    if ($("wb-auto-compact")) {
      body.auto_compact = $("wb-auto-compact").checked;
      const at = $("wb-compact-at").value.trim(), keep = $("wb-compact-keep").value.trim();
      if (at !== "" && (!/^\d+$/.test(at) || +at < 40 || +at > 100)) { msg.textContent = "⚠ Compact at is 40 to 100 %."; return; }
      if (keep !== "" && (!/^\d+$/.test(keep) || +keep < 4 || +keep > 40)) { msg.textContent = "⚠ Messages kept whole are 4 to 40."; return; }
      if (at !== "") body.compact_at = +at;
      if (keep !== "") body.compact_keep = +keep;
    }
    if (rounds !== "") body.max_asks = +rounds;
    if (builds !== "") body.variants = +builds;
    const mine = ++requestSeq, p = projectId;
    try {
      const d = await call("POST", body);
      if (mine === requestSeq && p === projectId) { show(d); msg.textContent = "Saved for this project."; }
    } catch (e) { if (mine === requestSeq && p === projectId) msg.textContent = "⚠ " + e.message; }
  }
  // exported as soon as the script runs: the project can be opened (workbench.js) before DOMContentLoaded, and a later export would miss it
  root.wbSamplingLoad = load;
  root.wbSamplingCancel = () => { projectId = 0; requestSeq++; };
  if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", init); else init();
})(typeof window !== "undefined" ? window : globalThis);
