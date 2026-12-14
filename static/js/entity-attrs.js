"use strict";
// The entity editor's Attributes rows and the `## Attributes` block of the body. Only the block is the
// editor's: bullets elsewhere in the body are prose and are never collected, moved or removed.
// See docs/AI_STATS_AND_QUESTIONS_PLAN.md §1.3 (B1) — collecting stray bullets and re-prepending them
// used to rewrite a body on every save and delete the text above the block.
(function (root) {
  const HEADING = /^ {0,3}##[ \t]*attributes\b/i;
  const ANY_HEADING = /^ {0,3}#/;
  const FENCE = /^ {0,3}(`{3,}|~{3,})/;
  const ROW = /^ {0,3}[*+-][ \t]+\*\*([^*]+)\*\*[: \t]+(.+)$/;

  function split(body) {
    return String(body == null ? "" : body).split(/\r?\n/);
  }

  function eol(body) {
    return String(body || "").indexOf("\r\n") >= 0 ? "\r\n" : "\n";
  }

  // rows = [[key, value], …] in body order; range = [firstLine, lastLineExclusive] of the block, or null.
  // The range ends with the last row, so blank lines and prose after the block are not part of it.
  function parse(body) {
    const lines = split(body);
    const rows = [];
    let fence = null, from = -1, lastRow = -1, stop = -1;
    for (let i = 0; i < lines.length; i++) {
      const ln = lines[i];
      const f = FENCE.exec(ln);
      if (f) {
        if (!fence) fence = f[1];
        else if (fence.length <= f[1].length && f[1][0] === fence[0]) fence = null;
        if (fence && from >= 0) { stop = i; break; }
        continue;
      }
      if (fence) continue;
      if (from < 0) {
        if (HEADING.test(ln)) from = i;
        continue;
      }
      if (ANY_HEADING.test(ln) || !ln.trim()) { if (ln.trim()) stop = i; continue; }
      const m = ROW.exec(ln);
      if (m) { rows.push([m[1].trim(), m[2].trim()]); lastRow = i; }
      else stop = i;
    }
    if (from < 0) return { rows, range: null };
    const to = lastRow >= 0 ? lastRow + 1 : (stop >= 0 ? stop : lines.length);
    return { rows, range: [from, to] };
  }

  function clean(rows) {
    const out = [];
    (Array.isArray(rows) ? rows : []).forEach((r) => {
      const pair = Array.isArray(r) ? r : [r && r.key, r && r.val != null ? r.val : r && r.value];
      const key = String((pair && pair[0]) || "").replace(/\*/g, "").replace(/\s+/g, " ").trim();
      const val = String((pair && pair[1]) || "").replace(/\r?\n/g, " ").replace(/\s+/g, " ").trim();
      if (key && val) out.push([key, val]);
    });
    return out;
  }

  function blockLines(rows) {
    return ["## Attributes"].concat(clean(rows).map((r) => `* **${r[0]}**: ${r[1]}`));
  }

  // Rebuild the body with these rows, in place. No block and rows given: one is prepended. No rows: the
  // block is removed. Text outside the block is kept exactly as it was.
  function write(body, rows) {
    const text = String(body == null ? "" : body);
    const nl = eol(text);
    const lines = split(text);
    const p = parse(text);
    const list = clean(rows);

    if (!list.length) {
      if (!p.range) return text;
      const before = lines.slice(0, p.range[0]);
      const after = lines.slice(p.range[1]);
      while (before.length > 1 && !before[before.length - 1].trim()) before.pop();
      while (after.length > 1 && !after[0].trim()) after.shift();
      const keepApart = before.length && after.some((l) => l.trim());
      return before.concat(keepApart ? [''] : [], after).join(nl);
    }

    const block = blockLines(list);
    if (p.range) return lines.slice(0, p.range[0]).concat(block, lines.slice(p.range[1])).join(nl);
    const rest = text.replace(/^[ \t\r\n]+/, "");
    return block.join(nl) + (rest ? nl + nl + rest : nl);
  }

  const api = { parse, write, clean };
  if (typeof module !== "undefined" && module.exports) module.exports = api;
  root.ndAttrs = api;
})(typeof window !== "undefined" ? window : globalThis);
