"use strict";
// AI Chat: the model's answer drawn with the Workbench's Markdown (workbench-markdown.js: tables with a toolbar, nested and task lists, rules, safe links,
// ```chart blocks) instead of the page's old minimal converter. Two parts:
//  * html(text): the whole answer as HTML (a finished message, a message loaded from a saved chat). null when the Markdown module is missing: the caller keeps its old converter.
//  * stream(el, opts): the answer of a streaming reply. The page used to replace the bubble's innerHTML on every token; that throws away an open table menu, a "Chart this"
//    chart, an expanded view and the reader's text selection. stream() renders at most once per animation frame, splits the answer into its top-level blocks and
//    touches only the blocks whose HTML changed (in practice the last one or two), so the rest of the answer stays as it is.
// Everything the model writes is escaped by the Markdown module (no raw HTML, http(s)/mailto/site links only). No citations and no project: no file chips, no "Save to files".
(function (root) {
  const OPTS = { breaks: true, hshift: 0 };   // a single line break stays a line break, "# " stays an h1 (as the old converter did)
  function md() {
    if (root.wbMarkdown) return root.wbMarkdown;
    try { return typeof require !== "undefined" ? require("./workbench-markdown.js") : null; } catch (e) { return null; }
  }
  function html(text) {
    const M = md();
    if (!M) return null;
    try { return M.render(String(text == null ? "" : text), [], OPTS); } catch (e) { return null; }
  }
  function blocks(text) {
    const M = md();
    if (!M) return null;
    try { return M.renderBlocks(String(text == null ? "" : text), [], OPTS); } catch (e) { return null; }
  }

  // what to do to the blocks on the page (prev: the HTML of each one now) to show the new ones: keep, replace, add; and how many to drop from the end
  function plan(prev, next) {
    const ops = [];
    for (let i = 0; i < next.length; i++) ops.push(i >= prev.length ? "add" : prev[i] === next[i] ? "keep" : "replace");
    return { ops, drop: Math.max(0, prev.length - next.length) };
  }

  function stream(el, opts) {
    opts = opts || {};
    const win = el.ownerDocument.defaultView || root;
    const raf = opts.raf || (win.requestAnimationFrame ? win.requestAnimationFrame.bind(win) : (f) => setTimeout(f, 16));
    const caf = opts.caf || (win.cancelAnimationFrame ? win.cancelAnimationFrame.bind(win) : clearTimeout);
    const doc = el.ownerDocument;
    let text = "", shown = [], groups = [], noteNodes = [], handle = 0, last = null;

    const make = (h) => { const t = doc.createElement("template"); t.innerHTML = h; return Array.from(t.content.childNodes); };
    const nearBottom = () => { const s = opts.scroller; return !s || s.scrollHeight - s.scrollTop - s.clientHeight < 140; };
    // a reader selecting text inside a block that is still growing: leave that block alone until the reply ends
    function selectionIn(nodes) {
      try {
        const sel = win.getSelection && win.getSelection();
        if (!sel || sel.isCollapsed || !sel.rangeCount) return false;
        return nodes.some((n) => n.contains && (n.contains(sel.anchorNode) || n.contains(sel.focusNode)));
      } catch (e) { return false; }
    }
    // after the last block, past any chart the reader made with "Chart this" under a table
    function tailRef() {
      const lastGroup = groups[groups.length - 1];
      let ref = lastGroup && lastGroup.length ? lastGroup[lastGroup.length - 1].nextSibling : noteNodes.length ? noteNodes[noteNodes.length - 1].nextSibling : el.firstChild;
      while (ref && ref.nodeType === 1 && ref.classList && ref.classList.contains("wb-chart-gen")) ref = ref.nextSibling;
      return ref;
    }
    // the message list has CSS scroll-behavior: smooth; following a stream needs an instant jump or it falls behind the text
    function jump(s) {
      try { s.scrollTo({ top: s.scrollHeight, behavior: "instant" }); } catch (e) { s.scrollTop = s.scrollHeight; }
      if (s.scrollHeight - s.scrollTop - s.clientHeight > 2) s.scrollTop = s.scrollHeight;
    }
    function paint(force) {
      handle = 0;
      const next = blocks(text);
      if (!next) {
        if (last !== text) { last = text; el.innerHTML = (opts.note || "") + (opts.fallback ? opts.fallback(text) : ""); }
        return;
      }
      const stick = nearBottom();
      const p = plan(shown, next);
      let changed = false;
      for (let i = 0; i < next.length; i++) {
        if (p.ops[i] === "keep") continue;
        if (p.ops[i] === "add") {
          const nodes = make(next[i]);
          const ref = tailRef();
          nodes.forEach((n) => el.insertBefore(n, ref));
          groups[i] = nodes; shown[i] = next[i]; changed = true;
        } else {
          const old = groups[i];
          if (!force && selectionIn(old)) continue;
          const nodes = make(next[i]);
          const open = old.some((n) => n.querySelector && n.querySelector(".wb-viz-menu[open]"));
          if (open) nodes.forEach((n) => { if (n.querySelectorAll) n.querySelectorAll(".wb-viz-menu").forEach((m) => m.setAttribute("open", "")); });
          old[0].before(...nodes);
          old.forEach((n) => n.remove());
          groups[i] = nodes; shown[i] = next[i]; changed = true;
        }
      }
      for (let k = 0; k < p.drop; k++) { const g = groups.pop(); shown.pop(); if (g) g.forEach((n) => n.remove()); changed = true; }
      if (changed && stick && opts.scroller) jump(opts.scroller);
      if (opts.onPaint && changed) opts.onPaint();
    }
    return {
      // the answer so far (the whole text, not a delta)
      set(t) { text = String(t == null ? "" : t); if (!handle) handle = raf(() => paint(false)); },
      // the small "ℹ️ model note" line above the answer (html is the page's own, already escaped)
      note(h) {
        const nodes = h ? make(h) : [];
        const anchor = noteNodes.length ? noteNodes[0] : el.firstChild;
        nodes.forEach((n) => el.insertBefore(n, anchor));
        noteNodes.forEach((n) => n.remove());
        noteNodes = nodes;
      },
      // paint right now (the end of the reply, a stop, an error): everything, selection or not
      flush() { if (handle) { caf(handle); handle = 0; } paint(true); },
      cancel() { if (handle) { caf(handle); handle = 0; } },
    };
  }

  const api = { html, blocks, plan, stream };
  root.NdChatMd = api;
  if (typeof module !== "undefined" && module.exports) module.exports = api;
})(typeof window !== "undefined" ? window : globalThis);
