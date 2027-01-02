"use strict";
// The Workbench's Markdown → HTML: headings, nested and task lists, GFM tables (with a toolbar), quotes, rules, code fences, ```chart blocks,
// citations ([S1]), made-file chips and the nd-script / nd-output fold. Pure string functions: the page and the node tests share them.
// Everything the model writes is escaped (no raw HTML); links are http(s), mailto or on this site only.
(function (root) {
  const esc = (s) => String(s == null ? "" : s).replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;").replace(/"/g, "&quot;");
  const CH = () => root.wbChart || (typeof require !== "undefined" ? require("./workbench-chart.js") : null);
  const MAX_ROWS = 1000, MAX_COLS = 40, MAX_ATTR = 200000;

  // ── inline ──
  function safeUrl(u) {
    u = String(u).trim().replace(/^<|>$/g, "");
    if (/^https?:\/\/[^\s<>"]+$/i.test(u) || /^mailto:[^\s<>"]+$/i.test(u)) return u;
    if (/^\/(?!\/)[^\s<>"]*$/.test(u)) return u;
    return null;
  }
  function draftChip(cid, name, kind, flag) {
    const badge = flag === "dup" ? ' <span class="wb-draft-badge" title="The world or another draft already has an entity with this name">possible duplicate</span>' : flag === "upd" ? ' <span class="wb-draft-badge wb-draft-upd">changes an existing entity</span>' : "";
    const btn = (act, label) => '<button type="button" class="wb-draft-btn" data-act="' + act + '">' + label + "</button>";
    if (kind === "note") {
      // a note on an entry: `done` is one the project added at once, `shown` one that players would see
      const done = flag === "done";
      const who = flag === "shown" ? ' <span class="wb-draft-badge">Players will see it</span>' : ' <span class="wb-draft-kind">GM only</span>';
      return '<span class="wb-draft-chip" data-cid="' + esc(cid) + '" data-kind="note"><span class="wb-draft-name">📝 ' + esc(name || "Note") + '</span> <span class="wb-draft-kind">note</span>' + who + " " + btn("review", "Review") + (done ? "" : btn("apply", "Add note") + btn("discard", "Discard")) + '<span class="wb-draft-result" role="status" aria-live="polite">' + (done ? " Added." : "") + "</span></span>";
    }
    return '<span class="wb-draft-chip" data-cid="' + esc(cid) + '"><span class="wb-draft-name">✨ ' + esc(name || "Draft") + "</span>" + (kind ? ' <span class="wb-draft-kind">' + esc(kind) + "</span>" : "") + badge + " " + btn("review", "Review") + btn("apply", flag === "upd" ? "Apply change" : "Create") + btn("discard", "Discard") + '<span class="wb-draft-result" role="status" aria-live="polite"></span></span>';
  }
  function inline(t, cites, depth) {
    depth = depth || 0;
    const stash = [];
    const hold = (h) => { stash.push(h); return "\u0002" + (stash.length - 1) + "\u0003"; };
    let s = String(t).replace(/[\u0000-\u0003]/g, "");
    s = s.replace(/\\([\\`*_{}\[\]()#+\-.!|~<>])/g, (m, ch) => hold(esc(ch)));
    s = s.replace(/<br\s*\/?>/gi, () => hold("<br>"));
    s = s.replace(/`([^`\n]+)`/g, (m, c) => hold("<code>" + esc(c) + "</code>"));
    // a statistics draft the server started for a ```nd-stats block: one chip that opens it on the entity page
    s = s.replace(/\[\[stats:(\d+)\|([^|\]\n]*)\|(\d+)\]\]/g, (m, rid, name, eid) => hold('<a class="wb-stats-chip" href="/entity/' + esc(eid) + '#ai-stats=' + esc(rid) + '" target="_blank" rel="noopener">🎲 Statistics drafted for ' + esc(name || ("entity " + eid)) + " — open</a>"));
    // (WB-13) a draft the chat staged from an `nd-draft` block: one chip with Review / Apply / Discard (the page wires the buttons; the result shows on the chip)
    s = s.replace(/\[\[draft:(\d+)\|([^|\]\n]*)\|([^|\]\n]*)\|([^|\]\n]*)\]\]/g, (m, cid, name, kind, flag) => hold(draftChip(cid, name, kind, flag)));
    s = s.replace(/!\[([^\]\n]*)\]\([^)\n]*\)/g, (m, alt) => hold(esc(alt)));
    s = s.replace(/\[([^\]\n]+)\]\(\s*((?:[^()\s]|\([^()\s]*\))+)(?:\s+"[^"\n]*")?\s*\)/g, (m, label, url) => {
      const u = safeUrl(url);
      const inner = depth < 3 ? inline(label, cites, depth + 1) : esc(label);
      return u ? hold('<a href="' + esc(u) + '" target="_blank" rel="noopener noreferrer">' + inner + "</a>") : hold(inner);
    });
    s = s.replace(/\[((?:[SW]\d+)(?:\s*,\s*[SW]\d+)*)\]/g, (m, list) => hold(list.split(/\s*,\s*/).map((id) => {
      const c = (cites || []).find((x) => x.id === id);
      return '<a class="wb-cite" data-cite="' + id + '"' + (c && c.url ? ' href="' + esc(c.url) + '" target="_blank" rel="noopener"' : "") + (c ? ' title="' + esc((c.title || "") + (c.excerpt ? ": " + String(c.excerpt).slice(0, 280) : "")) + '"' : "") + ">" + id + "</a>";
    }).join("")));
    s = s.replace(/(^|[\s(])(https?:\/\/[^\s<>()]+[^\s<>().,;:!?'"])/g, (m, pre, url) => pre + hold('<a href="' + esc(url) + '" target="_blank" rel="noopener noreferrer">' + esc(url) + "</a>"));
    s = esc(s);
    s = s.replace(/\*\*\*(?=\S)([^*\n]+?)\*\*\*/g, "<strong><em>$1</em></strong>");
    s = s.replace(/\*\*(?=\S)([\s\S]*?\S)\*\*/g, "<strong>$1</strong>");
    s = s.replace(/(^|[^\w])__(?=\S)([\s\S]*?\S)__(?!\w)/g, "$1<strong>$2</strong>");
    s = s.replace(/(^|[^*\w])\*(?=[^\s*])([^*\n]*?[^\s*])\*(?!\*)/g, "$1<em>$2</em>");
    s = s.replace(/(^|[^\w])_(?=[^\s_])([^_\n]*?[^\s_])_(?!\w)/g, "$1<em>$2</em>");
    s = s.replace(/~~(?=\S)([^~\n]*?\S)~~/g, "<del>$1</del>");
    return s.replace(/\u0002(\d+)\u0003/g, (m, i) => stash[+i] == null ? "" : stash[+i]);
  }

  // ── tables ──
  function splitRow(line) {
    let t = line.trim();
    if (t.startsWith("|")) t = t.slice(1);
    const cells = []; let cur = "", esc1 = false;
    for (let i = 0; i < t.length; i++) {
      const ch = t[i];
      if (esc1) { cur += ch === "|" ? "|" : "\\" + ch; esc1 = false; }
      else if (ch === "\\") esc1 = true;
      else if (ch === "|") { cells.push(cur.trim()); cur = ""; }
      else cur += ch;
    }
    if (esc1) cur += "\\";
    if (cur.trim() !== "" || !/\|\s*$/.test(line.trim()) || !cells.length) cells.push(cur.trim());
    return cells;
  }
  const DELIM_CELL = /^:?-+:?$/;
  // a delimiter row: `---|:---:|---:`; `last`: it is the final line of the text (a streaming answer may show only part of it)
  function delimRow(line, headCount, last) {
    if (!/\|/.test(line) || !/^[\s|:\-]+$/.test(line)) return null;
    const cells = splitRow(line);
    if (!cells.length || !cells.every((c) => DELIM_CELL.test(c))) return null;
    if (cells.length !== headCount && !(last && cells.length < headCount)) return null;
    return cells.map((c) => (c[0] === ":" && c.slice(-1) === ":" ? "c" : c.slice(-1) === ":" ? "r" : c[0] === ":" ? "l" : ""));
  }
  const BLOCK_START = /^\s{0,3}(#{1,6}\s|>|```|~~~|[-*_]\s*[-*_]\s*[-*_][-*_\s]*$)/;
  function tableAt(lines, i) {
    const head = lines[i];
    if (head == null || !/\|/.test(head) || i + 1 >= lines.length) return null;
    const hc = splitRow(head);
    if (!hc.length) return null;
    const align = delimRow(lines[i + 1], hc.length, i + 2 === lines.length);
    if (!align) return null;
    const rows = []; let j = i + 2;
    while (j < lines.length && lines[j].trim() && /\|/.test(lines[j]) && !BLOCK_START.test(lines[j])) { rows.push(splitRow(lines[j])); j++; }
    const cols = Math.min(hc.length, MAX_COLS);
    const norm = (r) => { const o = r.slice(0, cols); while (o.length < cols) o.push(""); return o; };
    return { head: norm(hc), align: norm(align.concat(new Array(cols).fill(""))).map((a, k) => align[k] || ""), rows: rows.slice(0, MAX_ROWS).map(norm), end: j, cut: rows.length > MAX_ROWS };
  }
  const ICON = {
    copy: '<svg viewBox="0 0 16 16" width="14" height="14" aria-hidden="true"><rect x="5" y="5" width="8" height="9" rx="1.5" fill="none" stroke="currentColor" stroke-width="1.4"/><path d="M3 11V3.5A1.5 1.5 0 0 1 4.5 2H10" fill="none" stroke="currentColor" stroke-width="1.4"/></svg>',
    down: '<svg viewBox="0 0 16 16" width="14" height="14" aria-hidden="true"><path d="M8 2v8m0 0L5 7m3 3 3-3M3 13h10" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/></svg>',
    chart: '<svg viewBox="0 0 16 16" width="14" height="14" aria-hidden="true"><path d="M3 13V3m0 10h10M6 11V8m3 3V5m3 6V9" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round"/></svg>',
    expand: '<svg viewBox="0 0 16 16" width="14" height="14" aria-hidden="true"><path d="M9.5 2.5h4v4m-11 3v4h4m7-11L9 7m-2 2-4.5 4.5" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"/></svg>',
  };
  const btn = (act, label, icon) => '<button type="button" class="wb-viz-btn" data-wb-act="' + act + '" title="' + label + '" aria-label="' + label + '">' + icon + "</button>";
  function renderTable(t, cites, pid) {
    const al = (k) => (t.align[k] ? ' class="wb-al-' + t.align[k] + '"' : "");
    const data = JSON.stringify({ rows: [t.head].concat(t.rows), align: t.align });
    let h = '<div class="wb-tbl"' + (pid ? ' data-pid="' + pid + '"' : "") + (data.length < MAX_ATTR ? ' data-table="' + esc(data) + '"' : "") + '><div class="wb-viz-bar" role="toolbar" aria-label="Table actions"><span class="wb-viz-cap">Table · ' + t.rows.length + (t.rows.length === 1 ? " row" : " rows") + "</span>" +
      '<details class="wb-viz-menu"><summary title="Copy" aria-label="Copy">' + ICON.copy + '</summary><div class="wb-viz-pop"><button type="button" data-wb-act="copy-md">Copy as Markdown</button><button type="button" data-wb-act="copy-tsv">Copy as TSV (spreadsheet)</button></div></details>' +
      btn("csv", "Download CSV", ICON.down) + btn("chart", "Chart this", ICON.chart) + btn("expand", "Expand", ICON.expand) + '</div><div class="wb-tbl-scroll" tabindex="0" role="region" aria-label="Table"><table><thead><tr>';
    t.head.forEach((c, k) => { h += '<th scope="col"' + al(k) + ">" + inline(c, cites) + "</th>"; });
    h += "</tr></thead><tbody>";
    t.rows.forEach((r) => { h += "<tr>" + r.map((c, k) => "<td" + al(k) + ">" + inline(c, cites) + "</td>").join("") + "</tr>"; });
    return h + "</tbody></table></div>" + (t.cut ? '<div class="wb-viz-note">Showing the first ' + MAX_ROWS + " rows</div>" : "") + "</div>";
  }
  // plain text of a cell (markup removed, citations kept) for CSV / TSV
  function plain(c) {
    return String(c == null ? "" : c).replace(/<br\s*\/?>/gi, " ").replace(/!?\[([^\]\n]*)\]\([^)\n]*\)/g, "$1").replace(/`([^`\n]+)`/g, "$1").replace(/(\*\*\*|\*\*|__|~~)/g, "").replace(/(^|[^\w*])[*_]([^*_\n]+)[*_](?!\w)/g, "$1$2").replace(/\\([\\`*_|~])/g, "$1");
  }
  function csvCell(v) {
    let s = plain(v);
    if (/^[=+\-@\t\r]/.test(s) && !/^[-+]?\d+(\.\d+)?$/.test(s)) s = "'" + s;
    return /[",\n\r]/.test(s) ? '"' + s.replace(/"/g, '""') + '"' : s;
  }
  const tableCsv = (rows) => rows.map((r) => r.map(csvCell).join(",")).join("\r\n") + "\r\n";
  const tableTsv = (rows) => rows.map((r) => r.map((c) => plain(c).replace(/[\t\r\n]+/g, " ")).join("\t")).join("\n") + "\n";
  function tableMd(rows, align) {
    const cell = (c) => String(c == null ? "" : c).replace(/\|/g, "\\|").replace(/\n/g, " ");
    const dl = rows[0].map((_, k) => (align && align[k] === "c" ? ":---:" : align && align[k] === "r" ? "---:" : align && align[k] === "l" ? ":---" : "---"));
    return [rows[0].map(cell), dl].concat(rows.slice(1).map((r) => r.map(cell))).map((r) => "| " + r.join(" | ") + " |").join("\n") + "\n";
  }

  // ── charts ──
  function renderChart(text, complete, opts) {
    const C = CH();
    if (!C) return null;
    const src = String(text).trim();
    if (!complete) {
      const p = C.parseJson(src);
      if (!p.ok) return '<div class="wb-chart wb-chart-pending" role="status">Drawing the chart…</div>';
    }
    const r = C.render(src, {});
    if (!r.ok) return '<div class="wb-chart-err" role="alert"><strong>Chart not drawn:</strong> ' + esc(r.error) + '<details><summary>Chart spec</summary><pre><code>' + esc(src.slice(0, 3000)) + "</code></pre></details></div>";
    const spec = JSON.stringify(C.parseJson(src).value);
    const pid = opts && opts.pid ? Number(opts.pid) : 0;
    return '<figure class="wb-chart" data-spec="' + esc(spec.length < MAX_ATTR ? spec : "") + '"' + (pid ? ' data-pid="' + pid + '"' : "") + '><div class="wb-viz-bar" role="toolbar" aria-label="Chart actions"><span class="wb-viz-cap">' + esc(r.chart.type) + " chart</span>" +
      btn("svg", "Download SVG", ICON.down) + '<button type="button" class="wb-viz-btn wb-viz-txt" data-wb-act="png" title="Download PNG">PNG</button><button type="button" class="wb-viz-btn wb-viz-txt" data-wb-act="copy-img" title="Copy image">Copy image</button>' +
      (pid ? '<button type="button" class="wb-viz-btn wb-viz-txt" data-wb-act="save" title="Save to project files">Save to files</button>' : "") + btn("expand", "Expand", ICON.expand) + "</div>" +
      '<div class="wb-chart-body">' + r.svg + "</div>" + (r.notes.length ? '<figcaption class="wb-viz-note">' + esc(r.notes.join(". ")) + "</figcaption>" : "") + "</figure>";
  }

  // ── blocks ──
  const LIST = /^(\s*)([-*+•]|\d{1,9}[.)])(?:\s+(.*)|\s*)$/;
  const indentOf = (l) => { const m = /^[ \t]*/.exec(l)[0]; return m.replace(/\t/g, "    ").length; };
  const detab = (l) => l.replace(/^\t+/, (m) => "    ".repeat(m.length));
  const FENCE = /^\s{0,3}(`{3,}|~{3,})\s*(.*)$/;
  const HR = /^\s{0,3}([-*_])(?:\s*\1){2,}\s*$/;

  // the two faces of the quote's copy button: two sheets, and a tick once copied (an icon takes no line of its own on a phone)
  const icon = (d) => '<svg viewBox="0 0 24 24" width="18" height="18" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">' + d + "</svg>";
  const ICON_COPY = icon('<rect x="9" y="9" width="12" height="12" rx="2"/><path d="M5 15H4a1 1 0 0 1-1-1V4a1 1 0 0 1 1-1h10a1 1 0 0 1 1 1v1"/>');
  const ICON_DONE = icon('<path d="M4 12l5 5L20 6"/>');

  function blocks(lines, ctx, depth) { return blocksArr(lines, ctx, depth).join(""); }
  // the top-level blocks one by one (the AI Chat page patches a streaming answer block by block)
  function blocksArr(lines, ctx, depth) {
    const out = [];
    let para = [];
    const flush = () => { if (para.length) { out.push("<p>" + inline(para.join(ctx.breaks ? "<br>" : " "), ctx.cites) + "</p>"); para = []; } };
    const WF = root.wbFiles;
    let i = 0;
    while (i < lines.length) {
      const line = lines[i];
      let m;
      if ((m = FENCE.exec(line)) && !(m[1][0] === "`" && /`/.test(m[2]))) {
        flush();
        const fence = m[1], info = m[2], body = [];
        let j = i + 1, closed = false;
        while (j < lines.length) {
          const cm = /^\s{0,3}(`{3,}|~{3,})\s*$/.exec(lines[j]);
          if (cm && cm[1][0] === fence[0] && cm[1].length >= fence.length) { closed = true; break; }
          body.push(lines[j]); j++;
        }
        out.push(fenceHtml(info, body.join("\n"), closed, ctx));
        i = closed ? j + 1 : j;
        continue;
      }
      if (!line.trim()) { flush(); i++; continue; }
      const chip = WF && ctx.pid ? WF.fileLine(ctx.pid, line) : null;
      if (chip) { flush(); out.push("<p>" + chip + "</p>"); i++; continue; }
      if ((m = /^\s{0,3}(#{1,6})\s+(.*?)\s*#*\s*$/.exec(line))) { flush(); const lv = Math.min(m[1].length + (ctx.hshift == null ? 2 : ctx.hshift), 6); out.push("<h" + lv + ">" + inline(m[2], ctx.cites) + "</h" + lv + ">"); i++; continue; }
      if (HR.test(line)) { flush(); out.push("<hr>"); i++; continue; }
      const tb = tableAt(lines, i);
      if (tb) { flush(); out.push(renderTable(tb, ctx.cites, ctx.pid)); i = tb.end; continue; }
      if (/^\s{0,3}>/.test(line)) {
        flush();
        const q = []; let j = i;
        while (j < lines.length && /^\s{0,3}>/.test(lines[j])) { q.push(lines[j].replace(/^\s{0,3}>\s?/, "")); j++; }
        let inner = depth < 6 ? blocks(q, ctx, depth + 1) : "<p>" + esc(q.join(" ")) + "</p>";
        const one = /^<p>((?:(?!<\/?p>)[\s\S])*)<\/p>$/.exec(inner);
        const quote = "<blockquote>" + (one ? one[1] : inner) + "</blockquote>";
        // a prompt or a read-aloud text often arrives as a quote: one button copies it (the outermost quote only)
        out.push(depth ? quote : '<div class="wb-quote"><button type="button" class="wb-quote-copy" data-code="copy" title="Copy text" aria-label="Copy text">' + ICON_COPY + "</button>" + quote + "</div>");
        i = j; continue;
      }
      if (LIST.test(line) && depth < 8) { flush(); const r = list(lines, i, ctx, depth); out.push(r.html); i = r.end; continue; }
      para.push(line.trim()); i++;
    }
    flush();
    return out;
  }

  function pasteHtml(info, text, closed) {
    const P = root.wbPaste;
    const field = P.fieldOf(info) || "text";
    const notes = field === P.NOTES;
    const shown = P.clean(text);
    // (WB-41) a structured description also gets a preview made the way the entity page renders it (filled in by the page); Copy copies the raw markdown
    const structured = closed && !notes && P.looksStructured(shown);
    const view = structured ? '<button type="button" class="wb-paste-btn" data-paste="view" aria-pressed="false">Show markdown</button>' : "";
    const buttons = closed && !notes ? '<span class="wb-paste-actions">' + view + '<button type="button" class="wb-paste-btn" data-paste="copy">Copy</button><button type="button" class="wb-paste-btn" data-paste="put">Put into…</button></span>' : "";
    const prev = structured ? '<div class="wb-paste-preview md" hidden></div>' : "";
    return '<div class="wb-paste' + (structured ? " wb-paste-md" : "") + (notes ? " wb-paste-notes" : "") + (closed ? "" : " wb-paste-live") + '" data-field="' + esc(field) + '"><div class="wb-paste-head"><span class="wb-paste-label">' + esc(P.label(field)) + "</span>" + buttons + '</div>' + prev + '<div class="wb-paste-text">' + esc(shown) + "</div></div>";
  }

  function fenceHtml(info, text, closed, ctx) {
    const kind = String(info || "").trim().split(/\s+/)[0].toLowerCase();
    if (kind === "chart" || kind === "nd-chart") {
      const h = renderChart(text, closed, ctx);
      if (h) return h;
    }
    // (WB-28) a field of paste-ready entity text: a block with Copy and "Put into…" (workbench-chat.js listens for the buttons)
    if (kind === "nd-text" && root.wbPaste) return pasteHtml(info, text, closed);
    // a question for the GM: the card is drawn from the saved message, so the JSON never shows (an unfinished block says what is happening)
    if (kind === "nd-ask") return closed ? "" : '<div class="wb-ask-pending" role="status">The AI is preparing questions…</div>';
    const WF = root.wbFiles;
    const f = WF && WF.fence(info, text);
    if (f) {
      // a script that printed a chart spec: the output stays folded and the chart is drawn below it
      const C = CH();
      if (kind === "nd-output" && C && /^\s*\{[\s\S]*"series"/.test(text)) {
        const p = C.parseJson(text);
        if (p.ok && p.value && typeof p.value === "object" && C.normalize(p.value).ok) return f + renderChart(text, true, ctx);
      }
      return f;
    }
    const lang = /^[\w+#.-]{1,20}$/.test(kind) ? ' class="language-' + kind + '"' : "";
    // long lines wrap (md-viz.css) and the whole block can be copied: an image prompt is one long line
    const copy = closed === false ? "" : '<button type="button" class="wb-code-copy" data-code="copy">Copy</button>';
    return '<div class="wb-code">' + copy + "<pre><code" + lang + ">" + esc(text) + "</code></pre></div>";
  }

  function list(lines, start, ctx, depth) {
    const first = LIST.exec(lines[start]);
    const base = indentOf(lines[start]);
    const ordered = /\d/.test(first[2][0]);
    const startNo = ordered ? parseInt(first[2], 10) : 1;
    const items = [];
    let i = start;
    while (i < lines.length) {
      const m = LIST.exec(lines[i]);
      if (!m || indentOf(lines[i]) > base + 3 && items.length === 0) break;
      const ind = indentOf(lines[i]);
      if (items.length && (ind > base || !/\d/.test(m[2][0]) === ordered)) break;
      if (ind < base) break;
      const contentCol = ind + m[2].length + 1;
      const body = [m[3] == null ? "" : m[3]];
      i++;
      while (i < lines.length) {
        const l = lines[i];
        if (!l.trim()) {
          let k = i + 1; while (k < lines.length && !lines[k].trim()) k++;
          if (k < lines.length && indentOf(lines[k]) > ind) { body.push(""); i++; continue; }
          break;
        }
        const li = indentOf(l);
        if (li > ind) { body.push(detab(l).slice(Math.min(contentCol, li, detab(l).length - detab(l).trimStart().length))); i++; continue; }
        // a lazy continuation of the item's paragraph
        if (!LIST.test(l) && !BLOCK_START.test(l) && !HR.test(l) && !tableAt(lines, i) && body[body.length - 1].trim()) { body.push(l.trim()); i++; continue; }
        break;
      }
      items.push(body);
      if (i < lines.length && !lines[i].trim()) {
        let k = i; while (k < lines.length && !lines[k].trim()) k++;
        const nm = k < lines.length ? LIST.exec(lines[k]) : null;
        if (nm && indentOf(lines[k]) === base && (/\d/.test(nm[2][0]) === ordered)) { i = k; continue; }
        break;
      }
    }
    const tag = ordered ? "ol" : "ul";
    const html = "<" + tag + (ordered && startNo !== 1 ? ' start="' + startNo + '"' : "") + ">" + items.map((b) => {
      let task = "";
      const first1 = b[0];
      const tm = /^\[([ xX])\]\s+(.*)$/.exec(first1);
      if (tm) { task = '<input type="checkbox" disabled' + (tm[1] !== " " ? " checked" : "") + ' aria-label="' + (tm[1] !== " " ? "done" : "not done") + '"> '; b = [tm[2]].concat(b.slice(1)); }
      let inner = blocks(b, ctx, depth + 1);
      const ps = inner.match(/<p>/g);
      if (ps && ps.length === 1 && inner.startsWith("<p>")) inner = inner.replace(/^<p>([\s\S]*?)<\/p>/, "$1");
      return "<li" + (task ? ' class="wb-task"' : "") + ">" + task + inner + "</li>";
    }).join("") + "</" + tag + ">";
    return { html, end: i };
  }

  // opts.pid: the project (made-file chips and "Save to files" need it). opts.breaks: a single line break inside a paragraph stays a line break (the AI Chat page's
// stories and poems); opts.hshift: how many levels a heading moves down (default 2: # is an h3 in the Workbench; the chat page passes 0).
  function setup(text, cites, opts) {
    const lines = String(text == null ? "" : text).replace(/\r/g, "").split("\n").map(detab);
    return [lines, { cites: cites || [], pid: opts && opts.pid ? Number(opts.pid) : 0, breaks: !!(opts && opts.breaks), hshift: opts && opts.hshift != null ? Number(opts.hshift) || 0 : 2 }];
  }
  function render(text, cites, opts) { const a = setup(text, cites, opts); return blocks(a[0], a[1], 0); }
  function renderBlocks(text, cites, opts) { const a = setup(text, cites, opts); return blocksArr(a[0], a[1], 0); }

  // one listener for every code block on the page, whenever it was drawn
  function copyText(doc, text) {
    const fallback = () => {
      const a = doc.createElement("textarea"); a.value = text; a.setAttribute("readonly", ""); a.style.position = "fixed"; a.style.opacity = "0";
      doc.body.appendChild(a); a.select();
      let ok = false; try { ok = doc.execCommand("copy"); } catch (e) { /* not allowed */ }
      a.remove(); return ok;
    };
    const nav = root.navigator;
    // (a page opened over plain http on the home network has no clipboard API)
    if (nav && nav.clipboard && nav.clipboard.writeText) return nav.clipboard.writeText(text).then(() => true, fallback);
    return Promise.resolve(fallback());
  }
  if (root.document && root.document.addEventListener) {
    root.document.addEventListener("click", (e) => {
      const btn = e.target && e.target.closest && e.target.closest(".wb-code-copy, .wb-quote-copy");
      const quoted = btn && btn.classList.contains("wb-quote-copy");
      const from = btn && btn.parentNode.querySelector(quoted ? "blockquote" : "pre code");
      if (!from) return;
      // innerText keeps the line breaks of a quote's paragraphs
      copyText(root.document, quoted ? from.innerText.trim() : from.textContent).then((ok) => {
        if (ok && quoted) { btn.innerHTML = ICON_DONE; btn.title = "Copied"; btn.setAttribute("aria-label", "Copied"); }
        else btn.textContent = ok ? "Copied" : "Press Ctrl+C";
        setTimeout(() => { if (quoted) { btn.innerHTML = ICON_COPY; btn.title = "Copy text"; btn.setAttribute("aria-label", "Copy text"); } else btn.textContent = "Copy"; }, 1500);
      });
    });
  }

  const api = { render, renderBlocks, inline, esc, splitRow, tableCsv, tableTsv, tableMd, plain, safeUrl };
  root.wbMarkdown = api;
  root.wbChatMarkdown = render;
  if (typeof module !== "undefined" && module.exports) module.exports = api;
})(typeof window !== "undefined" ? window : globalThis);
