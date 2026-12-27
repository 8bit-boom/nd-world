"use strict";
// Paste-ready entity text (WB-28): the cleaner that mirrors the server's (world_workbench/paste.rs), the `nd-text field: <name>` blocks, and what a block
// becomes when it is put into an entity. Pure logic, shared by the page and the node tests.
(function (root) {
  const NOTES = "notes";
  const LABEL = "\\[\\s*\\p{L}[\\p{L}'’-]*(?:\\s\\p{L}[\\p{L}'’-]*)?\\s*\\]";
  const RE = {
    chip: /\[\[[^\]\n]*\]\]/g,
    cite: /\s?\[\s*S\d+(?:\s*[,;–-]\s*S?\d+)*\s*\]/g,
    boldLabel: new RegExp("\\*\\*\\s*" + LABEL + "\\s*\\*\\*", "gu"),
    label: new RegExp(LABEL + "(\\()?:?", "gu"),
  };
  const VERBS = ["write", "draft", "describe", "compose", "rewrite", "напиши", "написать", "опиши", "описать", "составь", "придумай", "сочини", "перепиши", "оформи", "сформулируй"];
  const NOUNS = ["entity", "character", "npc", "location", "place", "organization", "organisation", "faction", "guild", "creature", "monster", "item", "deity", "event", "description", "summary", "page", "lore", "profile", "bio", "backstory",
    "сущност", "персонаж", "нпс", "локаци", "место", "организаци", "фракци", "гильд", "существ", "монстр", "предмет", "божеств", "событи", "описани", "страниц", "лор", "биограф", "предыстори", "арен"];

  // Remove what leaked into a paste-ready block: evidence chips and citation marks, bracket labels, bold marks that no longer pair up.
  function clean(text) {
    // [gmonly] and [spoiler] hide what follows: removing one would show a secret to the players
    const hides = (m) => /gmonly|spoiler/i.test(m);
    let s = String(text == null ? "" : text).replace(RE.chip, "").replace(RE.boldLabel, (m) => (hides(m) ? m : "")).replace(RE.cite, "");
    s = s.replace(RE.label, (m, paren) => (paren || hides(m) ? m : ""));
    const lines = s.split("\n").map((line) => {
      let l = line.split("****").join("");
      if (l.split("**").length % 2 === 0) l = l.split("**").join("");
      return l.replace(/[ \t]{2,}/g, " ").replace(/[ \t]+([,.;:!?])/g, "$1").replace(/\s+$/, "");
    });
    return lines.join("\n").trim().replace(/\n{3,}/g, "\n\n");
  }

  function wantsEntityText(text) {
    const t = String(text || "").toLowerCase();
    return VERBS.some((v) => t.includes(v)) && NOUNS.some((n) => t.includes(n));
  }

  // "nd-text field: summary" → "summary" (null when the fence is not an nd-text one)
  function fieldOf(info) {
    const m = /^\s*nd-text(?:\s+(.*))?$/i.exec(String(info || ""));
    if (!m) return null;
    const rest = (m[1] || "").trim();
    const f = /^field\s*[:=]?\s*(.*)$/i.exec(rest);
    return (f ? f[1] : rest).trim().toLowerCase();
  }

  function label(field) {
    const f = String(field || "").toLowerCase();
    if (f === NOTES) return "Notes for you (not part of the text)";
    if (f === "name") return "Name";
    if (f === "summary") return "Summary";
    if (f === "description" || f === "body") return "Description";
    return f ? f.charAt(0).toUpperCase() + f.slice(1).replace(/[_-]+/g, " ") : "Text";
  }

  // The closed nd-text blocks of an answer: [{field, text}]
  function blocks(answer) {
    const out = [];
    let cur = null;
    String(answer || "").split("\n").forEach((line) => {
      const t = line.replace(/^\s+/, "");
      if (cur) {
        if (t.replace(/\s+$/, "") === "```") { out.push({ field: cur.field, text: clean(cur.lines.join("\n")) }); cur = null; } else cur.lines.push(line);
      } else if (t.startsWith("```")) {
        const f = fieldOf(t.slice(3));
        if (f !== null) cur = { field: f, lines: [] };
      }
    });
    return out;
  }

  // TH-14: the last closed ```nd-theme block of an answer (a theme file a model wrote), or "". The server checks it like any import.
  function themeBlock(answer) {
    let out = "", cur = null;
    String(answer || "").split("\n").forEach((line) => {
      const t = line.trim();
      if (cur) {
        if (t === "```") { out = cur.join("\n").trim(); cur = null; } else cur.push(line);
      } else if (/^```\s*nd-theme\b/i.test(t)) cur = [];
    });
    return out;
  }

  // The payload of a staged entity draft from blocks (notes are never part of it). `only` limits it to one field.
  function payloadFrom(list, only) {
    const p = {};
    (list || []).forEach((b) => {
      if (!b.text || b.field === NOTES || (only && b.field !== only)) return;
      const key = { description: "body", body: "body", name: "name", summary: "summary", subtype: "subtype", folder: "folder" }[b.field];
      if (key) p[key] = b.text;
      else if (b.field === "tags" || b.field === "aliases") p[b.field] = b.text.split(/[,\n]/).map((x) => x.trim().replace(/^#/, "")).filter(Boolean);
      else if (b.field) { p.custom_fields = p.custom_fields || {}; p.custom_fields[b.field] = b.text; }
    });
    return p;
  }

  // (WB-41) What the GM sees for a description is what the entity page will show: the page asks the server, which renders the markdown with the entity
  // renderer and links the world's names. `post(text)` resolves to the html (or rejects); the answers are cached by text, and while it is pending (or when it
  // fails) the raw markdown stays on screen.
  const previews = new Map();
  const MAX_CACHED = 60;
  function preview(text, post) {
    const key = String(text || "");
    if (!key.trim()) return Promise.resolve(null);
    if (previews.has(key)) return previews.get(key);
    const p = Promise.resolve().then(() => post(key)).then((h) => (typeof h === "string" && h ? h : null)).catch(() => null);
    previews.set(key, p);
    if (previews.size > MAX_CACHED) previews.delete(previews.keys().next().value);
    p.then((h) => { if (h === null) previews.delete(key); });
    return p;
  }
  // does this block's text use markdown structure worth previewing?
  const looksStructured = (text) => /^(#{1,6}\s|\s*[-*]\s|\s*\d+\.\s|>\s|\|.*\|)/m.test(String(text || "")) || /\*\*[^*\n]+\*\*|^\s*---\s*$/m.test(String(text || ""));
  const clearPreviews = () => previews.clear();

  const api = { preview, looksStructured, clearPreviews, clean, wantsEntityText, fieldOf, label, blocks, payloadFrom, themeBlock, NOTES };
  if (typeof module !== "undefined" && module.exports) module.exports = api;
  root.wbPaste = api;
})(typeof window !== "undefined" ? window : globalThis);
