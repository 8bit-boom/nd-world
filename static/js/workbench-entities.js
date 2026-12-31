"use strict";
// The Entities tab (docs/ENTITIES_TAB_PLAN.md): the pure logic. A draft lives on the server, every field with its own revision; this file holds the save queue
// (one request at a time, a failed save is retried, typing during a save is kept), the conflicts with another device, what is still missing, and the copy of
// unsaved text kept in this browser. The drawing is in workbench-entities-ui.js. Shared with the node tests.
(function (root) {
  const SAVE_DELAY = 800, RETRY = [2000, 4000, 8000, 15000];

  const same = (a, b) => JSON.stringify(a === undefined ? null : a) === JSON.stringify(b === undefined ? null : b);
  const empty = (v) => v == null || (typeof v === "string" && !v.trim());

  // what a draft must have before it can be made
  function missing(values) {
    return ["name", "kind"].filter((k) => empty((values || {})[k]));
  }

  // What the line over the form says about the last AI step: null when there is nothing to say. `run` is the draft's step as the server has it.
  function runView(run, dismissed) {
    if (!run || !run.state || (dismissed && run.job_id === dismissed && run.state !== "running")) return null;
    if (run.state === "running") {
      // pictures of the entries it reads are looked at first; the server says which
      if (run.phase === "looking") return { kind: "running", text: run.looking || "Looking at pictures…", seconds: run.seconds || 0, buttons: ["skip", "stop"] };
      const phases = { kind: "Guessing the kind…", names: "Thinking of names…", links: "Looking for connections…", hooks: "Thinking of hooks…" };
      const text = run.waiting ? "Waiting for the chat" : run.step === "ideas" ? phases[run.phase] || "Looking for ideas…" : run.step === "check" ? "Checking against the sources…" : run.step === "questions" ? "Thinking of questions…" : run.step === "field" ? "Working on this field…" : run.phase === "facts" ? "Reading tags and fields…" : "Writing the text…";
      return { kind: "running", text, seconds: run.seconds || 0, buttons: ["stop"] };
    }
    if (run.state === "failed") return { kind: "failed", text: run.error || "The step failed", buttons: ["retry", "without"] };
    if (run.state === "stopped") return { kind: "stopped", text: "Stopped.", buttons: ["retry", "close"] };
    const buttons = run.cut ? ["continue", "close"] : ["close"];
    if (!run.cut && !run.note) return null;
    return { kind: "done", text: run.cut ? "The text stops early." : "", note: run.note || "", buttons };
  }

  // Where the Questions step stands: "thinking" (no card yet), "none", "open" (a card to answer), "answered" or "skipped"
  function askState(ask, run) {
    const has = !!(ask && ask.ask && (ask.ask.questions || []).length);
    if (!has && run && run.state === "running" && run.step === "questions") return "thinking";
    const status = (ask && ask.status) || "";
    if (status === "skipped" || status === "answered") return status;
    return has ? "open" : "none";
  }
  const given = (a) => !!(a && ((a.choices && a.choices.length) || String(a.other || "").trim() || a.decide));
  // The picks worth keeping of a card: those on questions the GM touched, else what the server already has. `values` is what the card holds now.
  function picks(values, touched, stored) {
    const have = (stored && stored.items) || [];
    return (values || []).map((v) => (touched && touched[v.id] ? v : have.find((a) => a.id === v.id))).filter(given);
  }

  // The copy of unsaved text: { set: {field: value}, idea? }. `storage` is localStorage (or nothing, in a private window).
  function readCopy(storage, key) {
    try { const c = JSON.parse(storage.getItem(key) || "null"); return c && typeof c === "object" ? c : null; } catch (e) { return null; }
  }
  function writeCopy(storage, key, copy) {
    try {
      if (!copy || (!Object.keys(copy.set || {}).length && copy.idea == null)) storage.removeItem(key);
      else storage.setItem(key, JSON.stringify(copy));
    } catch (e) { /* full or private: the server copy is what counts */ }
  }
  // what of a kept copy is worth offering back: only what differs from the draft as the server has it
  function restorable(copy, draft) {
    const set = {};
    Object.keys((copy && copy.set) || {}).forEach((k) => {
      const f = (draft.fields || {})[k];
      const now = f ? f.v : null;
      if (!same(copy.set[k], now) && !(empty(copy.set[k]) && empty(now))) set[k] = copy.set[k];
    });
    const out = { set };
    if (copy && typeof copy.idea === "string" && copy.idea !== (draft.idea || "")) out.idea = copy.idea;
    return Object.keys(set).length || out.idea != null ? out : null;
  }

  // The save queue of one draft.
  // opts: { send(body) -> Promise<{ok, fatal?, saved, conflicts, errors, checks, detail}>, changed(), saved(answer), timers?: {set, clear}, delay? }
  function createQueue(draft, opts) {
    const timers = opts.timers || { set: (fn, ms) => setTimeout(fn, ms), clear: (t) => clearTimeout(t) };
    const delay = opts.delay == null ? SAVE_DELAY : opts.delay;
    const values = {}, revs = {}, dirty = new Set(), conflicts = {}, errors = {}, byAi = new Set();
    let idea = draft.idea || "", step = draft.step || "idea", ideaDirty = false, stepDirty = false;
    let timer = null, flying = null, failures = 0, stopped = "";
    const q = {};
    // which fields the AI wrote; for the template's fields, each one of them ("tf:<id>")
    function noteAi(k, f) {
      if (k === "fields") { Array.from(byAi).filter((x) => x.startsWith("tf:")).forEach((x) => byAi.delete(x)); (f.ai || []).forEach((id) => byAi.add("tf:" + id)); } else if (f.by === "ai") byAi.add(k); else byAi.delete(k);
    }

    Object.keys(draft.fields || {}).forEach((k) => { values[k] = draft.fields[k].v; revs[k] = draft.fields[k].rev; noteAi(k, draft.fields[k]); });

    const unsaved = () => dirty.size > 0 || ideaDirty || stepDirty;
    // fields waiting for the GM to choose a side are not sent
    const sendable = () => Array.from(dirty).filter((k) => !conflicts[k]);
    const due = () => sendable().length > 0 || ideaDirty || stepDirty;

    function status() {
      if (stopped) return "stopped";
      if (failures) return "retry";
      if (flying) return "saving";
      if (Object.keys(conflicts).length) return "conflict";
      if (Object.keys(errors).length) return "refused";
      return unsaved() ? "waiting" : "saved";
    }
    const tell = () => { if (opts.changed) opts.changed(); };

    function schedule(ms) {
      if (timer != null) timers.clear(timer);
      timer = timers.set(() => { timer = null; run(); }, ms);
    }

    function run() {
      if (flying) return flying;
      if (stopped || !due()) return Promise.resolve();
      if (timer != null) { timers.clear(timer); timer = null; }
      const set = {}, sent = {};
      sendable().forEach((k) => { set[k] = { v: values[k], rev: revs[k] || 0 }; sent[k] = values[k]; });
      const body = { set };
      const sentIdea = ideaDirty ? idea : null, sentStep = stepDirty ? step : null;
      if (sentIdea != null) body.idea = sentIdea;
      if (sentStep != null) body.step = sentStep;
      let failed = false;
      flying = Promise.resolve().then(() => opts.send(body)).catch(() => null).then((r) => {
        if (!r || !r.ok) {
          if (r && r.fatal) stopped = r.detail || "This draft can no longer be saved.";
          failed = true;
          return;
        }
        failures = 0;
        Object.keys(r.saved || {}).forEach((k) => {
          revs[k] = r.saved[k];
          delete errors[k];
          if (same(values[k], sent[k])) dirty.delete(k); // typed on while it was on its way: still to be saved
        });
        Object.keys(r.conflicts || {}).forEach((k) => { conflicts[k] = r.conflicts[k]; });
        Object.keys(r.errors || {}).forEach((k) => { errors[k] = r.errors[k]; if (same(values[k], sent[k])) dirty.delete(k); });
        if (sentIdea != null && idea === sentIdea) ideaDirty = false;
        if (sentStep != null && step === sentStep) stepDirty = false;
        if (opts.saved) opts.saved(r);
      }).then(() => {
        flying = null;
        if (stopped) { /* nothing more is sent */ }
        else if (failed) { failures += 1; schedule(RETRY[Math.min(failures, RETRY.length) - 1]); }
        else if (due()) schedule(delay);
        tell();
      });
      tell();
      return flying;
    }

    q.values = () => values;
    q.value = (k) => values[k];
    q.idea = () => idea;
    q.step = () => step;
    q.revs = () => Object.assign({}, revs);
    q.conflicts = () => conflicts;
    q.errors = () => errors;
    q.status = status;
    q.stoppedWhy = () => stopped;
    q.unsaved = unsaved;
    q.copy = () => {
      const set = {};
      dirty.forEach((k) => { set[k] = values[k]; });
      return ideaDirty ? { set, idea } : { set };
    };
    q.set = (k, v) => {
      if (same(values[k], v) || (values[k] === undefined && v === "")) return;
      if (k === "fields") Object.keys(v || {}).forEach((id) => { if (!same((values[k] || {})[id], v[id])) byAi.delete("tf:" + id); });
      values[k] = v;
      byAi.delete(k);
      delete errors[k];
      dirty.add(k);
      schedule(delay);
      tell();
    };
    q.setIdea = (text) => { if (text === idea) return; idea = text; ideaDirty = true; schedule(delay); tell(); };
    q.setStep = (s) => { if (s === step) return; step = s; stepDirty = true; schedule(delay); tell(); };
    // save now (leaving a field, before Create); resolves when nothing more can be sent
    q.flush = async () => {
      for (let i = 0; i < 4; i++) {
        if (flying) { await flying; continue; }
        if (!due() || stopped) break;
        await run();
        if (failures) break;
      }
      return !unsaved();
    };
    q.keepMine = (k) => {
      if (!conflicts[k]) return;
      revs[k] = conflicts[k].rev;
      delete conflicts[k];
      dirty.add(k);
      schedule(0);
      tell();
    };
    q.takeTheirs = (k) => {
      if (!conflicts[k]) return;
      values[k] = conflicts[k].v;
      revs[k] = conflicts[k].rev;
      noteAi(k, conflicts[k]);
      delete conflicts[k];
      dirty.delete(k);
      tell();
    };
    // the draft was read again (the tab came back): take what changed elsewhere in the fields that have nothing unsaved. Returns the fields that changed.
    q.merge = (fresh) => {
      const changed = [];
      Object.keys(fresh.fields || {}).forEach((k) => {
        const f = fresh.fields[k];
        // an answer that was on its way while a newer save was acknowledged is older than what is here
        if (dirty.has(k) || conflicts[k] || f.rev <= (revs[k] || 0)) return;
        revs[k] = f.rev;
        noteAi(k, f);
        if (!same(values[k], f.v)) { values[k] = f.v; changed.push(k); }
      });
      if (!ideaDirty && (fresh.idea || "") !== idea) { idea = fresh.idea || ""; changed.push("idea"); }
      return changed;
    };
    // filled by the AI and not edited since
    q.byAi = (k) => byAi.has(k);
    q.stop = () => { if (timer != null) timers.clear(timer); timer = null; stopped = stopped || "closed"; };
    return q;
  }

  // ── editing an entity that exists ──
  const WARNINGS = {
    hidden: "This would drop GM-only or hidden blocks: {n}.",
    links: "This would drop links: {list}",
    headings: "This would drop headings: {list}",
    mentions: "This would no longer mention: {list}",
    shorter: "Most of the text would go. Words now and after: {old} and {new}.",
    wording: "Much of the old wording would be replaced.",
    removed: "This would remove: {list}",
    rename: "Links written with the old name “{name}” stop working. Add it to Other names to keep them.",
    taken: "Another entity is already called “{name}”.",
    leak: "This puts GM-only text where players can read it.",
    hidden_name: "Players can see this entity, and this names what they cannot: {list}",
  };
  // one warning of the server as { text, vars } for the translator
  function warningLine(w) {
    const list = w.list || [];
    const vars = { n: w.n, old: w.old, new: w.new, name: w.name, list: list.join(", ") + (w.n > list.length ? " …" : "") };
    return { text: WARNINGS[w.code] || "Check this change.", vars };
  }
  const savable = (i) => !i.blocked && !i.conflict;
  // ticked when the review opens: only a change that drops and reveals nothing
  const startsPicked = (i) => savable(i) && !i.leak && !(i.warnings || []).length;
  // what "Save" sends: only the ticked fields, each with the hash of the text the GM was shown
  function savePayload(items, picked, reveal) {
    const fields = {};
    (items || []).forEach((i) => { if (picked[i.key] && savable(i)) fields[i.key] = { mode: i.mode, hash: i.hash }; });
    return { fields, reveal: Object.keys(fields).filter((k) => reveal && reveal[k]) };
  }

  const api = { warningLine, startsPicked, savable, savePayload, SAVE_DELAY, RETRY, missing, runView, askState, picks, readCopy, writeCopy, restorable, createQueue };
  if (typeof module !== "undefined" && module.exports) module.exports = api;
  root.wbEnt = api;
})(typeof window !== "undefined" ? window : globalThis);
