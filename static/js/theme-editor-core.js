"use strict";
// The theme editor's document work (docs/WORLD_THEMES_PLAN.md TH-25), with no page: reading and writing one setting of a theme file by path, the short
// forms ("title": "engraved") opened only when something is written into them, undo and redo, and the names of new files. Whatever the editor does not know
// stays in the file exactly as it was. Tested by rust/nd-gateway/tests/theme_editor_core.js.
(function (root) {
  const isObj = (v) => v !== null && typeof v === "object" && !Array.isArray(v);
  const clone = (v) => (v === undefined ? undefined : JSON.parse(JSON.stringify(v)));
  const SHAPE = { sharp: "corners", soft: "corners", round: "corners", cut: "corners", none: "lines", thin: "lines", thick: "lines", double: "lines", dashed: "lines", flat: "depth", hard: "depth", glow: "depth", parchment: "set", terminal: "set", steel: "set", velvet: "set", paper: "set", glass: "set" };

  // `"cut thick glow"` as the object it stands for
  function shapeObject(text) {
    const words = String(text).toLowerCase().split(/[\s,+]+/).filter(Boolean);
    if (words.length === 1 && words[0] === "soft") return { corners: "soft", depth: "soft" };
    const out = {};
    for (const w of words) {
      let key = SHAPE[w];
      if (w === "soft" && out.corners) key = "depth";
      if (key) out[key] = w;
    }
    return out;
  }

  // The long form of the short value found at `path` (keys from the top of the file), or the value itself.
  function open(value, path) {
    const last = path[path.length - 1], parent = path[path.length - 2], grand = path[path.length - 3];
    if (typeof value === "string") {
      if (last === "title" && parent === "hero") return { style: value };
      if (last === "divider" && parent === "hero") return { builtin: value };
      if (["frame", "divider", "heading", "bullet"].includes(last) && parent === "ornaments") return { builtin: value };
      if (last === "logo" && parent === "brand") return { builtin: value };
      if (last === "ambience") return { kind: value };
      if (last === "shape" && path.length === 1) return shapeObject(value);
      if ((last === "hero" || last === "page") && parent === "backgrounds") return { layers: [{ pattern: value }] };
      if (typeof last === "number" && parent === "layers" && (grand === "hero" || grand === "page")) return { pattern: value };
      if (typeof last === "number" && parent === "stops") return { color: value };
      if (last === "colors" && parent === "title") return [value];
    }
    if (last === "animate" && typeof parent === "number" && isObj(value)) return [value];
    return value;
  }

  // The value at `path`, seen through the short forms. Never changes the document.
  function read(doc, path) {
    let at = doc;
    for (let i = 0; i < path.length; i++) {
      if (at === null || typeof at !== "object") return undefined;
      at = open(at[path[i]], path.slice(0, i + 1));
    }
    return at;
  }

  // A new document with `value` at `path`; `undefined` takes the key (or list entry) away, and an object or list that this leaves empty goes too.
  // Short forms on the way are opened; everything else is carried over untouched.
  function write(doc, path, value) {
    const out = clone(doc) || {};
    const chain = [out];
    for (let i = 0; i < path.length - 1; i++) {
      const at = chain[i], key = path[i];
      let next = open(at[key], path.slice(0, i + 1));
      if (next === null || typeof next !== "object") {
        if (value === undefined) return out;
        next = typeof path[i + 1] === "number" ? [] : {};
      }
      at[key] = next;
      chain.push(next);
    }
    let i = path.length - 1;
    if (value !== undefined) {
      chain[i][path[i]] = clone(value);
      return out;
    }
    for (; i >= 0; i--) {
      if (Array.isArray(chain[i])) chain[i].splice(path[i], 1); else delete chain[i][path[i]];
      if (i === 0 || Object.keys(chain[i]).length) break;
    }
    return out;
  }

  function move(doc, path, from, by) {
    const list = read(doc, path);
    const to = from + by;
    if (!Array.isArray(list) || to < 0 || to >= list.length) return doc;
    const next = clone(list);
    next.splice(to, 0, next.splice(from, 1)[0]);
    return write(doc, path, next);
  }

  // Undo and redo over whole documents. Edits with the same `key` less than a second apart (dragging a slider) are one step.
  function history(limit) {
    let past = [], future = [], lastKey = null, lastAt = 0;
    return {
      record(before, key, now) {
        if (!(key && key === lastKey && now - lastAt < 1000)) {
          past.push(JSON.stringify(before));
          if (past.length > (limit || 100)) past.shift();
        }
        lastKey = key; lastAt = now; future = [];
      },
      undo(current) { if (!past.length) return null; future.push(JSON.stringify(current)); lastKey = null; return JSON.parse(past.pop()); },
      redo(current) { if (!future.length) return null; past.push(JSON.stringify(current)); lastKey = null; return JSON.parse(future.pop()); },
      can: () => ({ undo: past.length > 0, redo: future.length > 0 }),
      // a file that the server now keeps is named, not carried, in every remembered step too
      rewrite(f) { past = past.map((s) => JSON.stringify(f(JSON.parse(s)))); future = future.map((s) => JSON.stringify(f(JSON.parse(s)))); },
    };
  }

  // Assets sent inline that the server now keeps become `{type, stored: true}`. `sent` is the document that was saved: a file of the same name that was
  // replaced meanwhile is left as it is.
  function markStored(doc, sent, kept) {
    if (!doc || !isObj(doc.assets)) return doc;
    let out = doc;
    for (const [name, a] of Object.entries(doc.assets)) {
      if (!kept[name] || !a || a.stored || !sent.assets || !sent.assets[name]) continue;
      if (a.svg !== sent.assets[name].svg || a.data !== sent.assets[name].data) continue;
      out = write(out, ["assets", name], { type: a.type, stored: true });
    }
    return out;
  }

  // A free asset name from a file's name: a-z, 0-9, _ and -, at most 40.
  function assetName(base, taken) {
    const stem = String(base || "").toLowerCase().replace(/\.[a-z0-9]+$/, "").replace(/[^a-z0-9_-]+/g, "-").replace(/^-+|-+$/g, "").slice(0, 36) || "file";
    let name = stem, i = 2;
    while (taken.includes(name)) name = stem + "-" + i++;
    return name;
  }

  function fontStack(family, category) {
    const end = category === "sans-serif" ? "sans-serif" : category === "monospace" ? "monospace" : category === "cursive" || category === "handwriting" ? "cursive" : "Georgia, serif";
    return "'" + family + "', " + end;
  }

  // What a colour box can show: #rrggbb, or null for a form it cannot.
  function hex6(c) {
    const s = String(c || "").trim();
    if (/^#[0-9a-f]{6}$/i.test(s)) return s.toLowerCase();
    if (/^#[0-9a-f]{3}$/i.test(s)) return ("#" + s[1] + s[1] + s[2] + s[2] + s[3] + s[3]).toLowerCase();
    return null;
  }

  const core = { clone, open, read, write, move, history, markStored, assetName, fontStack, hex6, shapeObject };
  if (typeof module !== "undefined" && module.exports) module.exports = core;
  root.ndThemeEditorCore = core;
})(typeof window !== "undefined" ? window : globalThis);
