"use strict";
// The pure part of the Campaign Room's "open in a new window" / "full screen on this page" buttons (session-room.js draws the buttons and calls these).
// A window that is full screen remembers where it was; that earlier place, never the full-screen one, is what the compact windows save for next time.
// Run under Node by tests/room_window.js.
(function (root) {
  const MIN_W = 260, MIN_H = 160, MARGIN = 8;

  const num = (n, d) => (Number.isFinite(n) ? n : d);

  // A saved or remembered place kept inside the screen (and never smaller than a usable window).
  function clampGeo(g, vw, vh) {
    g = g || {};
    const w = Math.max(Math.min(num(g.w, 520), vw - 2 * MARGIN), Math.min(MIN_W, vw));
    const h = Math.max(Math.min(num(g.h, 560), vh - 2 * MARGIN), Math.min(MIN_H, vh));
    const l = Math.max(0, Math.min(num(g.l, MARGIN), vw - Math.min(w, 100)));
    const t = Math.max(0, Math.min(num(g.t, 70), vh - 60));
    return { l, t, w, h, min: !!g.min };
  }

  // The place a full-screen window takes: the whole viewport.
  function fullGeo(vw, vh) { return { l: 0, t: 0, w: vw, h: vh, min: false }; }

  // State of one window: { full, saved }. Entering remembers the place it had (once: entering again keeps the first place).
  function initial() { return { full: false, saved: null }; }
  function enter(state, current) {
    if (state && state.full) return state;
    const c = current || {};
    return { full: true, saved: { l: c.l, t: c.t, w: c.w, h: c.h, min: !!c.min } };
  }
  // Leaving gives the place to go back to (inside the screen as it is now: the browser may have been resized meanwhile).
  function leave(state, vw, vh) {
    if (!state || !state.full) return { state: initial(), geo: null };
    return { state: initial(), geo: clampGeo(state.saved, vw, vh) };
  }
  // Only a window that is not full screen has a place worth saving as its normal one.
  function persistable(state) { return !(state && state.full); }

  // The labels of the second button, by state.
  function fullLabels(full) {
    return full
      ? { text: '⤡ Restore', title: 'Restore the window to its size (Esc)', aria: 'Restore window size' }
      : { text: '⤢', title: 'Full screen on this page: fill the whole window of the browser (Esc restores)', aria: 'Full screen on this page' };
  }

  // The address of the thing's own page, for "Open in a new browser window": a path of this site (an entity, a quest ...) or the file of a clip. Never the embedded
  // viewer address, never anything that leaves the site.
  function pageUrl(it) {
    if (!it) return '';
    const ok = (u) => typeof u === 'string' && u.charAt(0) === '/' && u.charAt(1) !== '/' && u.indexOf('\\') < 0 && u.indexOf('\n') < 0 && !/^\/api\//.test(u);
    if (ok(it.url)) return it.url;
    if (ok(it.media)) return it.media;
    return '';
  }

  // The features string that makes window.open open a new window (not a tab) of a sensible size, without a link back to this page.
  function popupFeatures(vw, vh) {
    const w = Math.max(480, Math.min(1280, Math.round(num(vw, 1280) * 0.85)));
    const h = Math.max(360, Math.min(900, Math.round(num(vh, 900) * 0.9)));
    return 'popup=yes,noopener,noreferrer,width=' + w + ',height=' + h;
  }

  // What Esc does: a full-screen viewer first, then the topmost full-screen window, then (compact layout only) the topmost window closes.
  // wins: [{ id, z, full }]; returns null when Esc has nothing to do here.
  function escapeAction(wins, dockFull, compact) {
    if (dockFull) return { action: 'dock' };
    const byZ = (wins || []).slice().sort((a, b) => num(b.z, 0) - num(a.z, 0));
    const top = byZ.find((w) => w.full);
    if (top) return { action: 'restore', id: top.id };
    if (compact && byZ.length) return { action: 'close', id: byZ[0].id };
    return null;
  }

  const core = { MIN_W, MIN_H, clampGeo, fullGeo, initial, enter, leave, persistable, fullLabels, pageUrl, popupFeatures, escapeAction };
  if (typeof module !== 'undefined' && module.exports) module.exports = core;
  root.roomWindowCore = core;
})(typeof window !== 'undefined' ? window : globalThis);
