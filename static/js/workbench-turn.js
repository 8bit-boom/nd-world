"use strict";
// Following a Workbench chat turn that the server is writing. The page only submits the question; the server runs the turn (docs/WORKBENCH_BACKGROUND.md)
// and the page polls GET .../turns/{id}?from=N for what came after offset N. Pure logic, shared by the page and the node tests: the offset bookkeeping,
// the retry delays, and a follower that survives a dropped connection (it says "reconnecting" and resumes from the last offset; it never gives up on a turn
// the server still has).
(function (root) {
  const STEADY = 1000;      // between two polls while the turn runs
  const MAX_WAIT = 15000;   // the longest wait after failures

  // 0 failures: the steady rate; then 1 s, 2 s, 4 s ... up to 15 s
  function delay(failures, steady) {
    if (!failures) return steady || STEADY;
    return Math.min(MAX_WAIT, 1000 * Math.pow(2, failures - 1));
  }

  function fresh() { return { text: "", offset: 0, cites: 0, notes: 0 }; }

  // what the page knows after one response: the text so far, the offset to ask from next, how many citations / note characters it has
  function apply(state, r) {
    const s = Object.assign(fresh(), state || {});
    if (!r || r.ok === false) return s;
    if (r.reset || (r.from === 0 && typeof r.text === "string")) s.text = r.text || "";
    else if (typeof r.text === "string" && r.text) s.text += r.text;
    if (typeof r.offset === "number") s.offset = r.offset;
    if (Array.isArray(r.citations)) s.cites = r.citations.length;
    if (typeof r.notes === "string") s.notes = Array.from(r.notes).length;
    return s;
  }

  function query(turnUrl, state) {
    const s = state || fresh();
    return turnUrl + "?from=" + s.offset + "&cites=" + s.cites + "&notes=" + s.notes;
  }

  // the answer still being written, in a saved chat's messages: its place and turn id
  function running(messages) {
    for (let i = (messages || []).length - 1; i >= 0; i--) {
      const m = messages[i];
      if (m && m.role === "assistant" && m.state === "running" && m.turn) return { index: i, turn: m.turn };
      if (m && m.role === "assistant") break;
    }
    return null;
  }

  // A response that says the server is not reachable right now (worth retrying) against one that says the turn is not there / not ours (not)
  function transient(status) { return !status || status === 408 || status === 425 || status === 429 || status >= 500; }

  function pendingKey(userId, projectId, clientKey) {
    const base = "nd-wb-pending:" + String(userId || "") + ":" + String(projectId || 0);
    return clientKey ? base + ":" + String(clientKey) : base;
  }
  function savePending(storage, key, value) {
    try { storage.setItem(key, JSON.stringify(Object.assign({ saved_at: Date.now() }, value))); return true; } catch (e) { return false; }
  }
  function readPending(storage, key) {
    try {
      const value = JSON.parse(storage.getItem(key) || "null");
      if (!value || !value.url || !value.body || !value.body.client_key) return null;
      return value;
    } catch (e) { return null; }
  }
  function clearPending(storage, key, clientKey) {
    try {
      const current = readPending(storage, key);
      if (clientKey && current && current.body.client_key !== clientKey) return false;
      storage.removeItem(key);
      return true;
    } catch (e) { return false; }
  }
  function pendingList(storage, userId, projectId) {
    const prefix = pendingKey(userId, projectId) + ":";
    const rows = [];
    try {
      for (let i = 0; i < storage.length; i++) {
        const key = storage.key(i);
        if (!key || !key.startsWith(prefix)) continue;
        const value = readPending(storage, key);
        if (value) rows.push({ key, value });
      }
    } catch (e) { return []; }
    return rows.sort((a, b) => Number(a.value.saved_at || 0) - Number(b.value.saved_at || 0));
  }

  // opts: url(state) -> string; fetchJson(url) -> Promise<{ok,status,data}> (rejects when the network is down); onUpdate(state, data); onDone(data, state);
  // onLink(true|false) (reconnecting or not); onFatal(status, data); timers: setTimer(fn, ms) -> id, clearTimer(id) (default: setTimeout)
  function follow(opts) {
    const setT = opts.setTimer || ((fn, ms) => setTimeout(fn, ms)), clearT = opts.clearTimer || ((id) => clearTimeout(id));
    let state = Object.assign(fresh(), opts.state || {}), timer = null, failures = 0, inflight = false, stopped = false, linked = true;
    const link = (ok) => { if (ok !== linked) { linked = ok; if (opts.onLink) opts.onLink(ok); } };
    async function poll() {
      if (stopped || inflight) return;
      inflight = true; timer = null;
      let res = null;
      try { res = await opts.fetchJson(opts.url(state)); } catch (e) { res = null; }
      inflight = false;
      if (stopped) return;
      if (!res || transient(res.status)) {
        failures++; link(false);
        timer = setT(poll, delay(failures));
        return;
      }
      if (!res.ok) { stopped = true; if (opts.onFatal) opts.onFatal(res.status, res.data); return; }
      failures = 0; link(true);
      const d = res.data || {};
      state = apply(state, d);
      if (opts.onUpdate) opts.onUpdate(state, d);
      if (d.status && d.status !== "running") { stopped = true; if (opts.onDone) opts.onDone(d, state); return; }
      timer = setT(poll, delay(0, opts.interval));
    }
    return {
      start() { if (!stopped && !inflight && timer === null) poll(); return this; },
      // the tab came back, or the network did: ask now instead of waiting out the delay
      kick() { if (stopped || inflight) return; if (timer !== null) clearT(timer); timer = null; failures = 0; poll(); },
      stop() { stopped = true; if (timer !== null) clearT(timer); timer = null; },
      state() { return state; },
      failures() { return failures; },
    };
  }

  const api = { delay, fresh, apply, query, running, transient, pendingKey, savePending, readPending, clearPending, pendingList, follow, STEADY, MAX_WAIT };
  if (typeof module !== "undefined" && module.exports) module.exports = api;
  root.wbTurn = api;
})(typeof window !== "undefined" ? window : globalThis);
