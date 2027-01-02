"use strict";
// Drafts & Changes in the Workbench: what a card shows, how the list is grouped, the edit form's fields, a line diff, and mixing variants field by field.
// Pure logic with no DOM access, shared by the page and the node tests.
(function (root) {
  const KIND_NAMES = { entity: "entity", entity_stats: "stats", quest: "quest", fact: "fact", rule: "rule", session: "session", random_table: "random table", entity_note: "note" };
  const GROUP_NAMES = { entity: "Entities", entity_stats: "Stats", quest: "Quests", fact: "Facts", rule: "Rules", session: "Sessions", random_table: "Random tables", entity_note: "Notes" };
  const HOW_WORDS = {
    exact: "has the same name",
    alias: "matches one of its names",
    normalised: "has almost the same name",
    translit: "is the same name in another spelling",
    similar: "has a similar name",
  };
  const SURE = ["exact", "alias", "normalised"];
  const MAX_DIFF_LINES = 2000;

  function esc(s) {
    return String(s == null ? "" : s).replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" }[c]));
  }

  // the choices of the visibility control of an update: an update changes who sees something only when the GM picks it
  const VISIBILITY = [["", "Leave as is"], ["true", "Players can see"], ["false", "GM only"]];

  // What an apply did not (or will not) take, in words: the server sends {code, name?, value?} (world_workbench/update.rs)
  const LEFT = {
    rel_unknown: "Connection not made, nothing is called that: {name}.",
    rel_self: "Connection not made, an entry cannot connect to itself: {name}.",
    rel_exists: "Connection already there: {name}.",
    rel_ambiguous: "Connection not made, two drafts are called that: {name}.",
    field_unknown: "No template field takes “{name}”. Its text: {value}",
    field_kept: "Field “{name}” already has text, so it was kept. Not used: {value}",
    kind: "The kind stays {name}. The draft says {value}.",
    template: "The template of this entry stays as it is.",
    note_exists: "This GM note is already there.",
    body_kept: "The description was not used: the entry already has one.",
    kept_summary: "The entry keeps its summary. Not used: {value}",
    kept_subtype: "The entry keeps its subtype. Not used: {value}",
    kept_folder: "The entry keeps its folder. Not used: {value}",
    list_full: "Not added, the list is full: {value}",
    visibility: "Who sees the entry was not changed.",
  };
  function notAppliedText(item, t) {
    const say = t || (root.ndI18n && root.ndI18n.t) || ((x) => x);
    const x = item || {};
    const words = say(LEFT[x.code] || String(x.code || ""));
    return words.split("{name}").join(String(x.name || "")).split("{value}").join(String(x.value || ""));
  }

  // The fields of the edit form. `template` is the entity template ({fields:[{key,label}]}) when the kind has one; its fields are edited under `fields`.
  function fieldsFor(kind, template, action) {
    const f = (key, label, type, extra) => Object.assign({ key, label, type }, extra || {});
    const seen = () => (action === "update" ? f("visible_to_players", "Players can see it", "tri", { options: VISIBILITY }) : f("visible_to_players", "Players can see it", "bool"));
    if (kind === "entity") {
      const fields = [f("name", "Name", "line"), f("kind", "Kind", "kind"), f("subtype", "Subtype", "line"), f("summary", "Summary", "area", { rows: 3 }), f("body", "Description", "area", { rows: 8 }), f("gm_note", "GM note", "area", { rows: 3 }), f("tags", "Tags", "list"), f("aliases", "Other names", "list"), f("folder", "Folder", "line"), seen()];
      if (action === "update") fields.shift();
      const extra = template && Array.isArray(template.fields) ? template.fields : [];
      extra.forEach((t) => { if (t && t.key) fields.push(f("fields." + t.key, t.label || t.key, "line", { custom: true })); });
      return fields;
    }
    if (kind === "entity_note") return [f("text", "Note", "area", { rows: 6 }), f("visible_to_players", "Players can see it", "bool")];
    if (kind === "quest") return [f("title", "Title", "line"), f("summary", "Summary", "area", { rows: 3 }), f("body", "Details", "area", { rows: 6 }), f("status", "Status", "line"), f("category", "Category", "line"), seen()];
    if (kind === "fact") return [f("content", "Fact", "area", { rows: 4 }), seen()];
    if (kind === "rule") return [f("title", "Title", "line"), f("body", "Rule text", "area", { rows: 8 })];
    if (kind === "session") return [f("title", "Title", "line"), f("summary", "Summary", "area", { rows: 4 })];
    if (kind === "random_table") return [f("name", "Name", "line"), f("description", "Description", "area", { rows: 3 })];
    return [];
  }

  // The template fields a payload carries, as a template for the form ({fields: [{key, label}]})
  function templateOf(payload) {
    const p = payload || {};
    return { fields: Object.keys(Object.assign({}, p.fields || {}, p.custom_fields || {})).map((key) => ({ key, label: key })) };
  }

  // A description split for review: what everyone reads, what only the GM reads, and what only some readers read
  function splitHidden(body) {
    const gm = [], limited = [];
    const open = String(body || "")
      .replace(/\[gmonly\]([\s\S]*?)(?:\[\/gmonly\]|$)/gi, (_, t) => { if (t.trim()) gm.push(t.trim()); return ""; })
      .replace(/\[for=[0-9][^\]]*\]([\s\S]*?)\[\/for\]|\[reveal=[^\]]*\]([\s\S]*?)\[\/reveal\]/gi, (_, a, b) => { const t = (a || b || "").trim(); if (t) limited.push(t); return ""; })
      .replace(/\n{3,}/g, "\n\n").trim();
    return { open, gm, limited };
  }

  // where a connection of a waiting draft goes, in words
  const LINK_STATES = { exists: ["ok", "exists"], set: ["info", "in this set"], ambiguous: ["warn", "two drafts share this name"], missing: ["warn", "not found"] };
  function linkState(state) { const s = LINK_STATES[state] || LINK_STATES.missing; return { tone: s[0], text: s[1] }; }

  // The payload with the connection at `index` pointed at an entry (`{id, name}`) or at another draft (`{change, name}`)
  function pointLink(payload, index, to) {
    const rels = (Array.isArray(payload && payload.relations) ? payload.relations : []).slice();
    const was = rels[index];
    if (!was) return Object.assign({}, payload || {});
    const next = { to: String(to.name || ""), type: (typeof was === "string" ? "" : was.type) || "" };
    if (to.id) next.to_id = to.id; else if (to.change) next.to_change = to.change;
    rels[index] = next;
    return Object.assign({}, payload, { relations: rels });
  }

  // The applied changes, those one "Apply all" made together: [{set, items}] for sets of two or more still applied, then the rest under set 0
  function setsOf(applied) {
    const by = new Map();
    (applied || []).forEach((c) => { const s = (c.checks && c.checks.set) || 0; if (!by.has(s)) by.set(s, []); by.get(s).push(c); });
    const out = [], rest = [];
    (applied || []).forEach((c) => {
      const s = (c.checks && c.checks.set) || 0;
      if (s && by.get(s).length > 1) { if (!out.some((g) => g.set === s)) out.push({ set: s, items: by.get(s) }); }
      else rest.push(c);
    });
    if (rest.length) out.push({ set: 0, items: rest });
    return out;
  }

  // What an "Undo this set" did, in words
  function undoSetText(data, t) {
    const say = t || (root.ndI18n && root.ndI18n.t) || ((x) => x);
    const n = ((data && data.undone) || []).length, kept = (data && data.kept) || [];
    let out = say("Undone: {n}.").split("{n}").join(String(n));
    if (kept.length) out += " " + say("Kept: {list}").split("{list}").join(kept.map((k) => k.name + " (" + (k.reasons || []).join("; ") + ")").join(", "));
    return out;
  }

  function howWords(how) { return HOW_WORDS[how] || "looks similar"; }

  // Everything a card shows about one change, in words.
  // The lore hints of one draft as plain data: {names, relations, hiding, checked, conflicts:[{claim, label, title, quote}], note, dropped}
  function loreModel(checks, c) {
    const l = (checks && checks.lore) || {}, k = checks && checks.lore_check;
    const conflicts = k && Array.isArray(k.conflicts) ? k.conflicts.map((x) => ({ claim: String(x.claim || ""), label: String(x.passage_label || ""), title: String(x.title || ""), quote: String(x.quote || "") })) : [];
    return {
      names: Array.isArray(l.unknown_names) ? l.unknown_names.map(String) : [],
      relations: Array.isArray(l.unresolved_relations) ? l.unresolved_relations.map(String) : [],
      hiding: l.unclosed_hiding === true,
      checked: !!k && (k.passages || 0) > 0, conflicts, note: k && k.note ? String(k.note) : "", dropped: k && k.dropped ? Number(k.dropped) : 0,
    };
  }

  function cardModel(change) {
    const c = change || {};
    const checks = c.checks || {};
    const payload = c.payload || {};
    const badges = [];
    const draft = c.status === "draft";
    if (c.action === "create" && (c.kind === "entity" || c.kind === "entity_note")) {
      const shown = payload.visible_to_players === true;
      badges.push({ key: "visibility", tone: shown ? "warn" : "ok", text: shown ? "Players can see it" : "GM only" });
    }
    // an update that says who may see the entry is flagged, whatever it says
    if (c.action === "update" && typeof payload.visible_to_players === "boolean") {
      badges.push({ key: "visibility", tone: "warn", text: payload.visible_to_players ? "Players will see it" : "Will be hidden from players" });
    }
    if (checks.retargeted) badges.push({ key: "merge", tone: "info", text: "Merge (" + (checks.retargeted.strategy || "fill") + ")" });
    if (checks.fill) badges.push({ key: "filled", tone: "info", text: "Filled by AI" });
    if (checks.edited) badges.push({ key: "edited", tone: "info", text: "Edited" });
    const dupes = (checks.dupes || []).map((d) => ({
      id: d.id || 0, changeId: d.change_id || 0, name: d.name || "", kind: d.kind || "", how: d.how || "similar",
      sure: SURE.includes(d.how), text: (d.change_id ? "Another draft " : "“" + (d.name || "") + "” ") + howWords(d.how),
    }));
    if (dupes.some((d) => d.sure)) badges.push({ key: "dupes", tone: "danger", text: "Probably already exists" });
    else if (dupes.length) badges.push({ key: "dupes", tone: "warn", text: "Looks like an existing one" });
    const warnings = (checks.warnings || []).map(String);
    if (warnings.length) badges.push({ key: "warnings", tone: "warn", text: warnings.length + (warnings.length > 1 ? " warnings" : " warning") });
    // (WB-26) hints from the world: names it does not know (no model), and conflicts a "Check against the world" found (with the quote)
    const lore = loreModel(checks, c);
    if (lore.conflicts.length) badges.push({ key: "conflicts", tone: "danger", text: lore.conflicts.length + (lore.conflicts.length > 1 ? " conflicts" : " conflict") });
    else if (lore.checked) badges.push({ key: "checked", tone: "ok", text: "Checked: no conflicts" });
    if (lore.names.length) badges.push({ key: "names", tone: "info", text: "New names (" + lore.names.length + ")" });
    if (c.status === "error" || c.error) badges.push({ key: "error", tone: "danger", text: "Failed" });
    if (c.status === "applied") badges.push({ key: "applied", tone: "ok", text: "Applied" });
    if (c.status === "undone") badges.push({ key: "undone", tone: "info", text: "Undone" });
    const verb = c.action === "update" ? "Change" : "New";
    return {
      id: c.id, kind: c.kind, action: c.action, status: c.status, ref: c.ref || "",
      title: c.title || payload.name || payload.title || "Untitled draft",
      label: verb + " " + (KIND_NAMES[c.kind] || c.kind),
      badges, warnings, dupes, lore, error: c.error || "",
      links: Array.isArray(c.links) ? c.links : [], waiting: Array.isArray(c.waiting) ? c.waiting : [],
      notApplied: (checks.not_applied || []).map((x) => notAppliedText(x)),
      canAddBelow: draft && !!checks.retargeted && (checks.not_applied || []).some((x) => x.code === "body_kept"),
      canCheck: draft && c.kind === "entity",
      canEdit: draft, canApply: draft || c.status === "error", canDiscard: draft || c.status === "error",
      canUndo: c.status === "applied", canMerge: draft && c.kind === "entity" && c.action === "create" && dupes.some((d) => d.id),
      mergeTarget: (dupes.find((d) => d.id && d.sure) || dupes.find((d) => d.id) || {}).id || 0,
    };
  }

  // Waiting drafts grouped by what they are, then the applied ones, then the ones that failed. Discarded and undone drafts are left out.
  function groupChanges(list) {
    const waiting = new Map();
    const applied = [], errors = [];
    (list || []).forEach((c) => {
      if (c.status === "draft") {
        // (WB-24) the drafts of one batch job stay together, newest batch first
        const batch = c.checks && c.checks.batch ? Number(c.checks.batch) : 0;
        const key = batch ? "batch:" + batch : c.kind + ":" + c.action;
        if (!waiting.has(key)) waiting.set(key, { key, batch, label: batch ? "Batch #" + batch : (c.action === "update" ? "Changes to " : "New ") + (GROUP_NAMES[c.kind] || c.kind).toLowerCase(), items: [] });
        waiting.get(key).items.push(c);
      } else if (c.status === "applied") applied.push(c);
      else if (c.status === "error") errors.push(c);
    });
    const groups = Array.from(waiting.values());
    groups.forEach((g) => g.items.sort((a, b) => a.id - b.id));
    groups.sort((a, b) => (a.batch || b.batch) ? (b.batch || 0) - (a.batch || 0) : (a.key.endsWith(":create") === b.key.endsWith(":create") ? a.key.localeCompare(b.key) : a.key.endsWith(":create") ? -1 : 1));
    return { waiting: groups, applied: applied.sort((a, b) => b.id - a.id), errors: errors.sort((a, b) => b.id - a.id), waitingCount: groups.reduce((n, g) => n + g.items.length, 0) };
  }

  // A line diff between two texts: [{t: "same" | "add" | "del", text}]
  function diffLines(before, after) {
    const a = String(before || "") ? String(before).split("\n") : [];
    const b = String(after || "") ? String(after).split("\n") : [];
    if (a.length > MAX_DIFF_LINES || b.length > MAX_DIFF_LINES) return a.map((text) => ({ t: "del", text })).concat(b.map((text) => ({ t: "add", text })));
    const n = a.length, m = b.length;
    const L = Array.from({ length: n + 1 }, () => new Array(m + 1).fill(0));
    for (let i = n - 1; i >= 0; i--) for (let j = m - 1; j >= 0; j--) L[i][j] = a[i] === b[j] ? L[i + 1][j + 1] + 1 : Math.max(L[i + 1][j], L[i][j + 1]);
    const out = [];
    let i = 0, j = 0;
    while (i < n && j < m) {
      if (a[i] === b[j]) { out.push({ t: "same", text: a[i] }); i++; j++; }
      else if (L[i + 1][j] >= L[i][j + 1]) out.push({ t: "del", text: a[i++] });
      else out.push({ t: "add", text: b[j++] });
    }
    while (i < n) out.push({ t: "del", text: a[i++] });
    while (j < m) out.push({ t: "add", text: b[j++] });
    return out;
  }

  // The same diff with long unchanged stretches folded to one {t: "gap", count} line
  function foldDiff(lines, context) {
    const k = context == null ? 2 : context;
    const keep = lines.map((l) => l.t !== "same");
    const near = lines.map((_, i) => { for (let d = -k; d <= k; d++) if (keep[i + d]) return true; return false; });
    const out = [];
    let gap = 0;
    lines.forEach((l, i) => { if (near[i]) { if (gap) out.push({ t: "gap", count: gap }); gap = 0; out.push(l); } else gap++; });
    if (gap) out.push({ t: "gap", count: gap });
    return out;
  }

  // One payload made from several variants: the first is the base, `picks` ({field: variant index}) takes single fields from the others.
  function mix(variants, picks) {
    const list = (variants || []).filter(Boolean);
    if (!list.length) return {};
    const out = Object.assign({}, list[0]);
    Object.keys(picks || {}).forEach((k) => {
      const v = list[picks[k]];
      if (v && Object.prototype.hasOwnProperty.call(v, k)) out[k] = v[k];
    });
    return out;
  }

  const toList = (s) => String(s || "").split(/[,\n]/).map((x) => x.trim().replace(/^#/, "")).filter(Boolean);

  // The edit form's values (key → value, `fields.x` for template fields) back into a payload. `base` keeps what the form does not show.
  function payloadFromForm(values, fields, base) {
    const out = Object.assign({}, base || {});
    const custom = Object.assign({}, out.fields || {}, out.custom_fields || {});
    delete out.custom_fields;
    // an empty box for something the draft never had stays out: it must not blank what the entry has
    const empty = (v) => v === "" || (Array.isArray(v) && !v.length);
    (fields || []).forEach((f) => {
      if (!Object.prototype.hasOwnProperty.call(values || {}, f.key)) return;
      let v = values[f.key];
      if (f.type === "tri") {
        if (v === "true" || v === true) out[f.key] = true;
        else if (v === "false" || v === false) out[f.key] = false;
        else delete out[f.key];
        return;
      }
      if (f.type === "list") v = Array.isArray(v) ? v : toList(v);
      else if (f.type === "bool") v = v === true || v === "true" || v === "on";
      else v = String(v == null ? "" : v);
      const into = f.custom ? custom : out;
      const key = f.custom ? f.key.slice("fields.".length) : f.key;
      if (empty(v) && !Object.prototype.hasOwnProperty.call(into, key)) return;
      into[key] = v;
    });
    if (Object.keys(custom).length) out.fields = custom;
    return out;
  }

  // What a payload holds for a form field, as the form shows it
  function formValue(payload, field) {
    const p = payload || {};
    let v = field.custom ? Object.assign({}, p.fields || {}, p.custom_fields || {})[field.key.slice("fields.".length)] : p[field.key];
    if (field.type === "list") return Array.isArray(v) ? v.join(", ") : String(v || "");
    if (field.type === "bool") return v === true;
    if (field.type === "tri") return v === true ? "true" : v === false ? "false" : "";
    return v == null ? "" : String(v);
  }

  // The words after a bulk apply: which ones worked and why the others did not
  function resultText(results, t) {
    const say = t || (root.ndI18n && root.ndI18n.t) || ((x) => x);
    const r = results || [];
    const ok = r.filter((x) => x.ok).length;
    const bad = r.filter((x) => !x.ok && !x.held);
    const held = r.filter((x) => x.held).length;
    const tail = held ? " " + say("Held back as likely duplicates: {n}. Choose on the card.").split("{n}").join(String(held)) : "";
    if (!bad.length) return ok + (ok === 1 ? " change applied." : " changes applied.") + tail;
    return ok + " applied, " + bad.length + " did not: " + bad.map((x) => "#" + x.id + " " + (x.detail || "failed")).join("; ") + tail;
  }

  const api = { esc, fieldsFor, cardModel, loreModel, groupChanges, diffLines, foldDiff, mix, payloadFromForm, formValue, howWords, resultText, toList, notAppliedText, templateOf, splitHidden, linkState, pointLink, setsOf, undoSetText };
  if (typeof module !== "undefined" && module.exports) module.exports = api;
  root.wbDrafts = api;
})(typeof window !== "undefined" ? window : globalThis);
