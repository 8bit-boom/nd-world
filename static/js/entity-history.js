"use strict";
// An entity's revision history (docs/ENTITY_HISTORY.md), GM only. The pure part (how the server's diff and list are drawn, what a restore sends, what the
// 409 says) is exported for Node (tests/entity_history.js); the rest opens the panel on a "History" button: the list of older states, a diff against
// the page as it is now (added / removed lines, readable on a phone), Restore with a confirmation step and delete of one old revision.
(function (root) {
  const esc = (v) => String(v == null ? "" : v).replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;").replace(/"/g, "&quot;");

  // "2026-12-12 17:53:46.547153" -> "2026-12-12 17:53"
  function when(stamp) {
    const m = /^(\d{4}-\d{2}-\d{2})[ T](\d{2}:\d{2})/.exec(String(stamp || ""));
    return m ? m[1] + " " + m[2] : String(stamp || "");
  }

  // the number on the History button: nothing for 0, 99+ beyond 99
  function badge(count) {
    const n = Math.max(0, Math.floor(Number(count) || 0));
    return n === 0 ? "" : n > 99 ? "99+" : String(n);
  }

  // One field's diff as HTML: a heading with the counts, then the lines (the server sends changed lines with a little context and "gap" markers).
  function renderChange(change) {
    const lines = Array.isArray(change && change.lines) ? change.lines : [];
    const head = '<div class="eh-field"><strong>' + esc(change.label || change.field) + "</strong>" +
      ' <span class="eh-counts"><span class="eh-plus">+' + (change.added | 0) + '</span> <span class="eh-minus">&minus;' + (change.removed | 0) + "</span> chars</span></div>";
    const rows = lines.map((l) => {
      if (l.t === "gap") return '<div class="eh-gap" role="separator">&hellip; ' + (l.n | 0) + " unchanged line" + (l.n === 1 ? "" : "s") + " &hellip;</div>";
      const sign = l.t === "add" ? "+" : l.t === "del" ? "−" : " ";
      const cls = l.t === "add" ? "eh-add" : l.t === "del" ? "eh-del" : "eh-eq";
      const label = l.t === "add" ? "added" : l.t === "del" ? "removed" : "unchanged";
      const text = l.x === "" ? "&nbsp;" : esc(l.x);
      return '<div class="eh-l ' + cls + '"><span class="eh-n" aria-hidden="true">' + esc(l.t === "add" ? l.b : l.a) + '</span><span class="eh-s" aria-hidden="true">' + sign +
        '</span><span class="eh-t"><span class="eh-vh">' + label + ": </span>" + text + "</span></div>";
    }).join("");
    return '<section class="eh-change">' + head + '<div class="eh-lines">' + rows + "</div>" + (change.cut ? '<div class="eh-gap">The diff is cut here (it is very long).</div>' : "") + "</section>";
  }

  function renderDiff(diff) {
    if (!diff || diff.same || !Array.isArray(diff.changes) || !diff.changes.length) return '<p class="eh-none">Nothing differs: the page says exactly this now.</p>';
    return diff.changes.map(renderChange).join("");
  }

  // One row of the list: the time, who/what made the change that replaced it, and how it differed.
  function renderRow(rev, selected) {
    return '<li><button type="button" class="eh-row' + (selected ? " is-on" : "") + '" data-rev="' + (rev.rev | 0) + '" aria-pressed="' + (selected ? "true" : "false") + '">' +
      '<span class="eh-when">' + esc(when(rev.created_at)) + '</span><span class="eh-src" title="What replaced this version">' + esc(rev.source || "") + "</span>" +
      '<span class="eh-sum">' + esc(rev.change || "no visible change") + (rev.truncated ? " (cut short)" : "") + "</span></button></li>";
  }

  // What to send to restore: the page's updated_at as it was when the list was loaded (the server answers 409 if it moved), or force.
  function restoreBody(updatedAt, force) {
    return force ? { expected: String(updatedAt || ""), force: true } : { expected: String(updatedAt || "") };
  }

  // What to tell the person for a restore answer
  function restoreOutcome(status, data) {
    data = data || {};
    if (status === 200 && data.changed === false) return { kind: "same", text: data.detail || "The page already says exactly that." };
    if (status === 200) return { kind: "done", text: "Restored. The text it replaced is kept as revision " + (data.new_revision | 0) + "." };
    if (status === 409 && data.conflict) return { kind: "conflict", text: data.detail || "The page changed after the history was opened." };
    return { kind: "error", text: data.detail || "Could not restore (HTTP " + status + ")." };
  }

  const core = { esc, when, badge, renderChange, renderDiff, renderRow, restoreBody, restoreOutcome };
  if (typeof module !== "undefined" && module.exports) module.exports = core;
  root.entityHistoryCore = core;
  if (typeof document === "undefined") return;

  const css = `
.eh-back{position:fixed;inset:0;background:rgba(0,0,0,.65);z-index:9999;display:flex;align-items:center;justify-content:center;padding:0}
.eh-panel{background:var(--bg2,#14141c);color:var(--text,#e8e8f0);border:1px solid var(--border,#333);border-radius:8px;width:min(1100px,96vw);height:min(86vh,800px);display:flex;flex-direction:column;overflow:hidden}
.eh-head{display:flex;align-items:center;gap:.6rem;padding:.6rem .8rem;border-bottom:1px solid var(--border,#333)}
.eh-head h2{margin:0;font-size:1.05rem;flex:1;min-width:0;overflow:hidden;text-overflow:ellipsis;white-space:nowrap}
.eh-x{min-width:44px;min-height:44px;background:none;border:1px solid var(--border,#333);color:inherit;border-radius:6px;cursor:pointer;font-size:1.1rem}
.eh-main{display:grid;grid-template-columns:minmax(240px,320px) 1fr;min-height:0;flex:1}
.eh-list{list-style:none;margin:0;padding:.4rem;overflow:auto;border-right:1px solid var(--border,#333)}
.eh-list li{margin:0 0 .3rem}
.eh-row{display:grid;grid-template-columns:1fr auto;gap:.1rem .5rem;width:100%;text-align:left;background:var(--bg3,#1c1c28);color:inherit;border:1px solid var(--border,#333);border-radius:6px;padding:.5rem .6rem;min-height:44px;cursor:pointer;font:inherit;font-size:.85rem}
.eh-row.is-on{border-color:var(--neon,#0ff);box-shadow:0 0 0 1px var(--neon,#0ff) inset}
.eh-when{font-weight:600}.eh-src{color:var(--text-dim,#9a9ab0);font-size:.78rem;text-align:right}
.eh-sum{grid-column:1/-1;color:var(--text-dim,#9a9ab0);font-size:.78rem}
.eh-detail{overflow:auto;padding:.6rem .8rem;min-width:0}
.eh-bar{display:flex;flex-wrap:wrap;gap:.5rem;align-items:center;margin-bottom:.6rem}
.eh-bar button{min-height:44px;padding:.4rem .9rem;border-radius:6px;border:1px solid var(--border,#333);background:var(--bg3,#1c1c28);color:inherit;cursor:pointer;font:inherit}
.eh-bar .eh-go{border-color:var(--neon,#0ff)}
.eh-bar .eh-danger{border-color:#f85149}
.eh-msg{margin:.4rem 0;font-size:.85rem}
.eh-confirm{border:1px solid var(--neon,#0ff);border-radius:6px;padding:.6rem;margin:.5rem 0;background:var(--bg3,#1c1c28)}
.eh-change{margin:0 0 1rem}
.eh-field{margin-bottom:.3rem;font-size:.9rem}
.eh-plus{color:#2ea043}.eh-minus{color:#f85149}
.eh-lines{border:1px solid var(--border,#333);border-radius:6px;overflow:hidden;font:12.5px/1.45 ui-monospace,SFMono-Regular,Menlo,Consolas,monospace}
.eh-l{display:grid;grid-template-columns:3.2em 1.4em 1fr;border-left:3px solid transparent}
.eh-n{color:var(--text-dim,#9a9ab0);text-align:right;padding:0 .4em;user-select:none}
.eh-s{text-align:center;user-select:none}
.eh-t{white-space:pre-wrap;overflow-wrap:anywhere;padding-right:.5em}
.eh-add{background:rgba(46,160,67,.2);border-left-color:#2ea043}
.eh-del{background:rgba(248,81,73,.2);border-left-color:#f85149}
.eh-gap{padding:.15rem .6rem;color:var(--text-dim,#9a9ab0);background:var(--bg3,#1c1c28);font-size:.75rem;text-align:center}
.eh-vh{position:absolute;width:1px;height:1px;overflow:hidden;clip:rect(0 0 0 0)}
.eh-none,.eh-empty{color:var(--text-dim,#9a9ab0)}
.eh-badge{display:inline-block;min-width:1.3em;padding:0 .35em;margin-left:.35em;border-radius:1em;background:var(--neon,#0ff);color:#000;font-size:.72rem;font-weight:700;text-align:center}
.eh-backbtn{display:none}
@media (max-width:700px){
  .eh-back{align-items:stretch}
  .eh-panel{width:100vw;height:100dvh;border-radius:0;border-width:0}
  .eh-main{grid-template-columns:1fr;grid-template-rows:1fr}
  .eh-list{border-right:0}
  .eh-main.has-pick .eh-list{display:none}
  .eh-main:not(.has-pick) .eh-detail{display:none}
  .eh-backbtn{display:inline-block}
}`;

  function el(tag, props, html) {
    const e = document.createElement(tag);
    Object.assign(e, props || {});
    if (html != null) e.innerHTML = html;
    return e;
  }

  async function api(path, method, body) {
    const opt = { method: method || "GET", credentials: "same-origin", headers: {} };
    if (body !== undefined) { opt.headers["Content-Type"] = "application/json"; opt.body = JSON.stringify(body); }
    const r = await fetch(path, opt);
    const data = await r.json().catch(() => ({}));
    return { status: r.status, data };
  }

  function open(entityId, onCount) {
    if (!document.getElementById("eh-style")) document.head.appendChild(el("style", { id: "eh-style" }, css));
    const prevFocus = document.activeElement;
    const back = el("div", { className: "eh-back" });
    const panel = el("div", { className: "eh-panel", role: "dialog" });
    panel.setAttribute("aria-modal", "true");
    panel.setAttribute("aria-labelledby", "eh-title");
    const title = el("h2", { id: "eh-title", textContent: "History" });
    const closeBtn = el("button", { type: "button", className: "eh-x", textContent: "✕" });
    closeBtn.setAttribute("aria-label", "Close history");
    const head = el("div", { className: "eh-head" });
    head.append(title, closeBtn);
    const main = el("div", { className: "eh-main" });
    const list = el("ul", { className: "eh-list" });
    const detail = el("div", { className: "eh-detail", tabIndex: -1 });
    main.append(list, detail);
    panel.append(head, main);
    back.appendChild(panel);
    document.body.appendChild(back);
    let state = { revs: [], updatedAt: "", picked: 0 };

    function close() {
      document.removeEventListener("keydown", onKey, true);
      back.remove();
      if (prevFocus && prevFocus.focus) prevFocus.focus();
    }
    function onKey(e) {
      if (e.key === "Escape") { e.stopPropagation(); close(); return; }
      if (e.key !== "Tab") return;
      const f = Array.from(panel.querySelectorAll("button:not([disabled]), a[href], [tabindex='0']")).filter((n) => n.offsetParent !== null);
      if (!f.length) return;
      const first = f[0], last = f[f.length - 1];
      if (e.shiftKey && document.activeElement === first) { e.preventDefault(); last.focus(); }
      else if (!e.shiftKey && document.activeElement === last) { e.preventDefault(); first.focus(); }
    }
    document.addEventListener("keydown", onKey, true);
    closeBtn.onclick = close;
    back.addEventListener("mousedown", (e) => { if (e.target === back) close(); });

    function drawList() {
      list.innerHTML = state.revs.length
        ? state.revs.map((r) => renderRow(r, r.rev === state.picked)).join("")
        : '<li class="eh-empty" style="padding:.6rem">No older versions yet. A version is kept each time this page is saved with a change.</li>';
      list.querySelectorAll(".eh-row").forEach((b) => { b.onclick = () => pick(Number(b.dataset.rev)); });
    }

    async function load(keep) {
      const { status, data } = await api("/api/entity/" + entityId + "/revisions");
      if (status !== 200) { detail.innerHTML = '<p class="eh-msg">' + esc(data.detail || "Could not load the history.") + "</p>"; return; }
      state.revs = data.revisions || [];
      state.updatedAt = data.entity.updated_at;
      title.textContent = "History — " + data.entity.name;
      if (onCount) onCount(data.count);
      if (!keep) state.picked = 0;
      main.classList.toggle("has-pick", !!state.picked);
      drawList();
      if (!state.picked) {
        detail.innerHTML = '<p class="eh-empty">' + (state.revs.length ? "Pick a version to see what it changed." : "") + " The newest " + data.max + " versions are kept.</p>";
        const first = list.querySelector(".eh-row");
        if (first) first.focus();
      }
    }

    async function pick(rev) {
      state.picked = rev;
      main.classList.add("has-pick");
      drawList();
      detail.innerHTML = '<p class="eh-empty">Loading…</p>';
      const { status, data } = await api("/api/entity/" + entityId + "/revisions/" + rev + "/diff");
      if (status !== 200) { detail.innerHTML = '<p class="eh-msg">' + esc(data.detail || "Could not load that version.") + "</p>"; return; }
      const info = state.revs.find((r) => r.rev === rev) || {};
      detail.innerHTML = "";
      const bar = el("div", { className: "eh-bar" });
      const backBtn = el("button", { type: "button", className: "eh-backbtn", textContent: "← All versions" });
      backBtn.onclick = () => { state.picked = 0; main.classList.remove("has-pick"); drawList(); const f = list.querySelector(".eh-row"); if (f) f.focus(); };
      const restore = el("button", { type: "button", className: "eh-go", textContent: "Restore this version" });
      const del = el("button", { type: "button", className: "eh-danger", textContent: "Delete this version" });
      bar.append(backBtn, restore, del);
      const note = el("p", { className: "eh-msg" }, "This is the page as it was before a <strong>" + esc(info.source) + "</strong> on " + esc(when(info.created_at)) + ". Below: what changed from it to the page as it is now (<span class=\"eh-plus\">added</span> / <span class=\"eh-minus\">removed</span>).");
      const slot = el("div", { role: "status" });
      detail.append(bar, note, slot, el("div", {}, renderDiff(data)));
      restore.disabled = !!data.same || !!info.truncated;
      if (info.truncated) slot.innerHTML = '<p class="eh-msg">This version was cut short when it was saved (the text was very long), so it can be read but not restored.</p>';
      restore.onclick = () => confirmBar(slot, "Restore this version? The page as it is now is saved as a new version first, so nothing is lost.", "Restore", () => doRestore(slot, false));
      del.onclick = () => confirmBar(slot, "Delete this version from the history? The page itself is not changed.", "Delete", () => doDelete(slot, rev));
      detail.focus();
    }

    function confirmBar(slot, text, label, go) {
      slot.innerHTML = "";
      const box = el("div", { className: "eh-confirm" });
      box.appendChild(el("p", { className: "eh-msg", textContent: text }));
      const bar = el("div", { className: "eh-bar" });
      const yes = el("button", { type: "button", className: "eh-go", textContent: label });
      const no = el("button", { type: "button", textContent: "Cancel" });
      no.onclick = () => { slot.innerHTML = ""; };
      yes.onclick = go;
      bar.append(yes, no);
      box.appendChild(bar);
      slot.appendChild(box);
      yes.focus();
    }

    async function doRestore(slot, force) {
      const { status, data } = await api("/api/entity/" + entityId + "/revisions/" + state.picked + "/restore", "POST", restoreBody(state.updatedAt, force));
      const out = restoreOutcome(status, data);
      if (out.kind === "conflict") {
        slot.innerHTML = "";
        const box = el("div", { className: "eh-confirm" });
        box.appendChild(el("p", { className: "eh-msg", textContent: out.text }));
        const bar = el("div", { className: "eh-bar" });
        const again = el("button", { type: "button", className: "eh-go", textContent: "Restore anyway" });
        const reload = el("button", { type: "button", textContent: "Reload the history" });
        again.onclick = () => doRestore(slot, true);
        reload.onclick = async () => { await load(true); await pick(state.picked); };
        bar.append(again, reload);
        box.appendChild(bar);
        slot.appendChild(box);
        return;
      }
      slot.innerHTML = '<p class="eh-msg" role="status">' + esc(out.text) + "</p>";
      if (out.kind === "done") {
        await load(false);
        detail.innerHTML = '<p class="eh-msg" role="status">' + esc(out.text) + ' <a href="/entity/' + entityId + '">Reload the page</a> to see it.</p>';
      }
    }

    async function doDelete(slot, rev) {
      const { status, data } = await api("/api/entity/" + entityId + "/revisions/" + rev + "/delete", "POST", {});
      if (status !== 200) { slot.innerHTML = '<p class="eh-msg">' + esc(data.detail || "Could not delete.") + "</p>"; return; }
      await load(false);
    }

    load(false);
    closeBtn.focus();
  }

  function init() {
    document.querySelectorAll("[data-eh-open]").forEach((btn) => {
      const id = btn.getAttribute("data-eh-open");
      const badgeEl = btn.querySelector(".eh-badge");
      const show = (n) => { if (!badgeEl) return; const t = badge(n); badgeEl.textContent = t; badgeEl.hidden = !t; btn.setAttribute("aria-label", "History" + (t ? ", " + n + " older versions" : "")); };
      btn.addEventListener("click", () => open(id, show));
      api("/api/entity/" + id + "/revisions").then((r) => { if (r.status === 200) show(r.data.count); }).catch(() => {});
    });
  }
  root.ndEntityHistory = { open, init };
  if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", init); else init();
})(typeof window !== "undefined" ? window : globalThis);
