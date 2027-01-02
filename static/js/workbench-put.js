"use strict";
// (WB-43) Put generated text into existing entities: the page's pure logic (modes, targets, what the project may write, the composer shortcut in English
// and Russian, the words of the reports). The final text is always composed on the server (world_workbench/put.rs); nothing here decides what gets written.
// Shared with the node tests.
(function (root) {
  const MODES = [
    { id: "replace", label: "Replace" },
    { id: "after", label: "Add after" },
    { id: "before", label: "Add before" },
    { id: "section", label: "Add as new ## section" },
    { id: "fill", label: "Fill only if empty" },
  ];
  const BASE_TARGETS = [
    { id: "name", label: "Name", oneLine: true },
    { id: "aliases", label: "Other names", list: true },
    { id: "summary", label: "Summary", oneLine: true },
    { id: "description", label: "Description" },
    { id: "tags", label: "Tags", list: true },
    { id: "gm_note", label: "GM note (a new note, GM only)", note: true },
  ];

  // the target a block of the answer belongs to (an nd-text block's field name); template fields are offered by the entity (field:<id>)
  function targetFor(field) {
    const f = String(field || "").toLowerCase();
    if (f === "name") return "name";
    if (f === "aliases" || f === "other_names") return "aliases";
    if (f === "summary") return "summary";
    if (f === "description" || f === "body" || f === "text" || f === "") return "description";
    if (f === "tags") return "tags";
    if (f === "notes" || f === "gm_note" || f === "gm_notes") return "gm_note";
    return f.startsWith("field:") ? f : "description";
  }

  // blocks of an answer that are about one entity: a second name, summary or description starts the next entity
  function groupBlocks(items) {
    const groups = [];
    let cur = null;
    const one = (f) => (f === "body" ? "description" : f);
    (items || []).forEach((it) => {
      const f = one(String(it.field || "").toLowerCase());
      const single = f === "name" || f === "summary" || f === "description";
      if (!cur || (single && cur.has[f])) { cur = { items: [], has: {} }; groups.push(cur); }
      if (single) cur.has[f] = true;
      cur.items.push(it);
    });
    return groups.map((g) => g.items);
  }

  // one new entity from a group: every block goes to its own place (name, other names, tags, folder, subtype, GM note, template fields, description).
  // A block with a name of its own is offered as a template field; the server keeps it in the description, under that name, when the kind has no such field.
  function entityOf(items) {
    const out = { name: "", summary: "", body: "", tags: "", note: "" };
    const add = (k, text, sep) => { out[k] = out[k] ? out[k] + (sep || "\n\n") + text : text; };
    (items || []).forEach((it) => {
      const text = String(it.text || "").trim();
      if (!text) return;
      const f = String(it.field || "").toLowerCase();
      if (f === "name") out.name = text.split("\n")[0].trim();
      else if (f === "summary") add("summary", text);
      else if (f === "tags") add("tags", text, ", ");
      else if (f === "aliases" || f === "other_names") add("aliases", text, ", ");
      else if (f === "folder" || f === "subtype" || f === "kind") out[f] = text.split("\n")[0].trim();
      else if (f === "notes" || f === "gm_note" || f === "gm_notes" || f === "secrets") add("note", text);
      else if (f === "" || f === "description" || f === "body" || f === "text") add("body", text);
      else {
        const key = f.startsWith("field:") ? f.slice(6) : f;
        out.fields = out.fields || {};
        out.fields[key] = out.fields[key] ? out.fields[key] + "\n\n" + text : text;
      }
    });
    if (!out.name) { const m = /^#+\s+(.+)$/m.exec(out.body); if (m) out.name = m[1].trim(); }
    return out;
  }

  // what the server's `create` takes, from such an entity: only what it has
  function createOf(e) {
    const out = {};
    ["name", "summary", "body", "tags", "aliases", "folder", "subtype"].forEach((k) => { if (e[k]) out[k] = e[k]; });
    if (e.note) out.gm_note = e.note;
    if (e.fields && Object.keys(e.fields).length) out.fields = e.fields;
    return out;
  }

  // which modes make sense for a target (the server refuses the others with words)
  function modesFor(target) {
    const t = String(target || "");
    if (t === "name") return [{ id: "replace", label: "Rename" }];
    if (t === "gm_note") return [{ id: "after", label: "Add a new note" }, { id: "replace", label: "Replace the newest GM note" }, MODES.find((m) => m.id === "fill")];
    if (t === "aliases") return [{ id: "after", label: "Add" }, { id: "replace", label: "Replace" }];
    if (t === "summary" || t === "tags") return MODES.filter((m) => m.id !== "section");
    return MODES;
  }

  // "ask each time" (the default), "Apply-now buttons" or "auto-apply drafts" from the project's write policy
  // the mode chosen before the GM picks one: nothing is replaced unasked where adding is the usual thing
  function defaultMode(target) { return target === "gm_note" || target === "aliases" ? "after" : "replace"; }

  function policyOf(writePolicy) {
    if (writePolicy === "auto_apply") return "auto";
    if (writePolicy === "draft_on_approval") return "apply_buttons";
    return "ask";
  }
  const POLICY_LABELS = { ask: "Ask each time", apply_buttons: "Apply-now buttons", auto: "Auto-apply drafts" };
  const WRITE_POLICY_FOR = { ask: "propose_only", apply_buttons: "draft_on_approval", auto: "auto_apply" };

  // the main button of the put flow for a policy
  function primaryAction(policy) { return policy === "ask" ? "stage" : "write"; }

  // ── the composer shortcut: "put this into Barracks", "create it as a location" (English and Russian) ──
  const FIELD_WORDS = [
    [/\b(?:summary|short description|blurb)\b|кратк\p{L}*\s+описани\p{L}*|саммари|резюме/iu, "summary"],
    [/\b(?:tags?)\b|тег\p{L}*|метк\p{L}*/iu, "tags"],
    [/\bgm[ -]?notes?\b|\bnotes?\b|заметк\p{L}*|примечани\p{L}*/iu, "gm_note"],
    [/\b(?:description|text|body|lore)\b|описани\p{L}*|текст\p{L}*/iu, "description"],
  ];
  const MODE_WORDS = [
    [/\s+(?:as\s+a\s+new\s+section|as\s+a\s+section|as\s+new\s+section|new\s+section)\s*$|\s+новым\s+разделом\s*$|\s+отдельным\s+разделом\s*$/iu, "section"],
    [/\s+(?:at\s+the\s+end|after\s+the\s+(?:existing\s+)?text|to\s+the\s+end|(?:and\s+)?keep\s+the\s+old\s+text)\s*$|\s+в\s+конец\s*$|\s+после\s+текста\s*$/iu, "after"],
    [/\s+(?:at\s+the\s+(?:start|beginning)|before\s+the\s+(?:existing\s+)?text|to\s+the\s+(?:start|beginning))\s*$|\s+в\s+начало\s*$|\s+перед\s+текстом\s*$/iu, "before"],
    [/\s+(?:only\s+if\s+(?:it\s+is\s+)?empty|if\s+empty)\s*$|\s+только\s+если\s+пусто\p{L}*\s*$|\s+если\s+пусто\p{L}*\s*$/iu, "fill"],
    [/\s+(?:replacing\s+the\s+(?:old\s+)?text|and\s+replace(?:\s+the\s+(?:old\s+)?text)?|overwrite)\s*$|\s+вместо\s+(?:старого\s+)?текста\s*$|\s+заменив\s+текст\s*$/iu, "replace"],
  ];
  const KIND_WORDS = {
    location: "location", place: "location", city: "location", town: "location", локация: "location", локацию: "location", место: "location", город: "location",
    character: "character", npc: "character", person: "character", персонаж: "character", персонажа: "character", нпс: "character",
    organization: "organization", organisation: "organization", faction: "organization", guild: "organization", организация: "organization", организацию: "organization", фракция: "organization", фракцию: "organization", гильдия: "organization", гильдию: "organization",
    creature: "creature", monster: "creature", существо: "creature", монстр: "creature", монстра: "creature",
    item: "item", object: "item", предмет: "item", вещь: "item",
    event: "event", событие: "event",
  };
  const PUT_EN = /^\s*(?:please\s+|pls\s+|now\s+)?(?:put|add|write|paste|save|insert|move|push|send|store|append)\s+(?:this|it|that|the\s+above|the\s+last\s+(?:answer|text)|the\s+text|(?:the\s+)?(?:summary|description|tags?|gm\s*notes?|notes?))(?:\s+(?:text|description|summary|tags?|answer))?\s+(?:in|into|to|onto|under|inside)\s+(?:the\s+)?(?:entity\s+|page\s+)?(.+?)\s*[.!]?\s*$/iu;
  const PUT_RU = /^\s*(?:пожалуйста[, ]+\s*)?(?:положи|добавь|запиши|внеси|вставь|сохрани|перенеси|закинь|помести)\s+(?:это|его|её|текст|выше|выше\s+написанное|(?:кратк\p{L}+\s+)?описание|саммари|теги|заметку)?\s*(?:в|во|к|на|для)\s+(?:сущность\s+|страницу\s+)?(.+?)\s*[.!]?\s*$/iu;
  const MAKE_EN = /^\s*(?:please\s+|pls\s+|now\s+)?(?:create|make|save|turn)\s+(?:this|it|that)\s+(?:into\s+|as\s+)(?:a\s+|an\s+|the\s+)?(?:new\s+)?(?:entity\s+(?:of\s+kind\s+)?|page\s+)?([\p{L}][\p{L} -]*?)(?:\s+(?:called|named)\s+["“']?(.+?)["”']?)?\s*[.!]?\s*$/iu;
  const MAKE_RU = /^\s*(?:пожалуйста[, ]+\s*)?(?:создай|сделай|сохрани|оформи)\s+(?:это|его|её)?\s*(?:как|в\s+виде)\s+(?:новую\s+|новый\s+|новое\s+)?([\p{L}][\p{L} -]*?)(?:\s+(?:под\s+названием|по\s+имени|называется)\s+["«“']?(.+?)["»”']?)?\s*[.!]?\s*$/iu;

  const NEW_NOTE = /^\s*(?:please\s+|pls\s+|now\s+|пожалуйста[, ]+\s*)?(?:(?:add|write)\s+notes?|(?:добавь|запиши)\s+заметк[уи])(?![\p{L}])/iu;

  function stripQuotes(s) { return String(s || "").trim().replace(/^["“«'`]+|["”»'`]+$/g, "").trim(); }

  function detectIntent(text) {
    const t = String(text || "").trim();
    if (!t || t.length > 200 || t.includes("\n")) return null;
    let m = MAKE_EN.exec(t) || MAKE_RU.exec(t);
    if (m) {
      const kind = KIND_WORDS[m[1].trim().toLowerCase()] || "";
      if (kind) return { type: "create", kind, name: stripQuotes(m[2] || ""), word: m[1].trim() };
    }
    // "add notes to Mara about the debt" asks the chat to write a note; it does not put the last answer anywhere
    if (NEW_NOTE.test(t)) return null;
    m = PUT_EN.exec(t) || PUT_RU.exec(t);
    if (!m) return null;
    let rest = m[1], mode = "";
    for (let guard = 0; guard < 3; guard++) {
      const hit = MODE_WORDS.find(([re]) => re.test(rest));
      if (!hit) break;
      if (!mode) mode = hit[1];
      rest = rest.replace(hit[0], "");
    }
    const name = stripQuotes(rest);
    if (!name || name.length > 120) return null;
    // the field named in the sentence ("put the summary into Barracks")
    const head = t.slice(0, t.length - m[1].length);
    const f = FIELD_WORDS.find(([re]) => re.test(head));
    return { type: "put", name, target: f ? f[1] : "", mode };
  }

  // ── pickers and reports ──
  function badgeOf(e) {
    if (e.about) return "this chat is about it";
    if (e.recent) return "put into lately";
    if (e.named) return "named in the text";
    return "";
  }
  // the other name a search found it by is shown too
  function rowLabel(e) { return (e.name || "(unnamed)") + (e.alias ? " (" + e.alias + ")" : "") + " · " + (e.kind || ""); }

  // the confident choice among the entities a name search found: one exact match, else a single result
  function pickOne(list, name) {
    const l = (list || []).filter((e) => e && e.id);
    const exact = l.filter((e) => e.exact || String(e.name || "").toLowerCase() === String(name || "").toLowerCase());
    if (exact.length === 1) return exact[0];
    if (!exact.length && l.length === 1) return l[0];
    return null;
  }

  // a sentence with a number in it, in the page's language
  function say(template, n) {
    const t = (root.ndI18n && root.ndI18n.t) || ((x) => x);
    return t(template).split("{n}").join(String(n));
  }
  const hiddenKept = (n) => say("Hidden blocks kept: {n}.", n);
  const hiddenTick = (n) => say("Also remove the hidden blocks ({n})", n);

  // one line for the whole bulk report
  function bulkLine(rep) {
    const parts = [];
    if (rep.applied) parts.push("wrote " + rep.applied);
    if (rep.noop) parts.push(rep.noop + " had nothing to change");
    if (rep.failed) parts.push(rep.failed + " failed");
    return parts.length ? parts.join(", ").replace(/^./, (c) => c.toUpperCase()) + "." : "Nothing was written.";
  }
  function itemLine(r, names) {
    const who = r.name || (names && names[r.i]) || "item " + (r.i + 1);
    if (r.ok === false) return who + ": not written — " + (r.detail || "it failed") + ".";
    if (r.noop) return who + ": nothing to change.";
    if (r.staged) return who + ": staged as a draft.";
    if (r.created) return "Created “" + who + "” (GM only).";
    return (r.label || "Text") + " of " + who + ": written" + (r.replayed ? " (already)" : "") + "." + (r.hidden_kept ? " " + hiddenKept(r.hidden_kept) : "");
  }
  // Undo all goes back through the changes newest first (an older write cannot be undone under a newer one that touched the same entity)
  function undoOrder(ids) { return (ids || []).slice().reverse(); }
  function undoLine(done, refused) {
    if (!refused) return "Undid " + done + " write" + (done === 1 ? "" : "s") + ".";
    return "Undid " + done + ", " + refused + " could not be undone (the entity was edited since): see Drafts & Changes.";
  }

  // the diff of a preview as rows for the page: {kind: add|del|eq|gap, text}
  function diffRows(lines) {
    return (lines || []).map((l) => (l.t === "gap" ? { kind: "gap", text: "… " + l.n + " unchanged line" + (l.n === 1 ? "" : "s") + " …" } : { kind: l.t, text: l.x || "" }));
  }
  function sizeLine(p) {
    if (!p.changed) return "No change: the entity already has this.";
    if (p.added_note) return "A new GM note of " + p.added + " characters.";
    return "+" + p.added + " / −" + p.removed + " characters.";
  }

  const api = { defaultMode, groupBlocks, entityOf, createOf, hiddenKept, hiddenTick, MODES, BASE_TARGETS, targetFor, modesFor, policyOf, primaryAction, POLICY_LABELS, WRITE_POLICY_FOR, detectIntent, badgeOf, rowLabel, pickOne, bulkLine, itemLine, undoOrder, undoLine, diffRows, sizeLine };
  if (typeof module !== "undefined" && module.exports) module.exports = api;
  root.wbPut = api;
})(typeof window !== "undefined" ? window : globalThis);
