"use strict";
// (WB-43) The page side of "Put into…": the entity picker, the preview with its diff, the write buttons that follow the project's write policy, bulk put,
// and the card the composer shortcut ("put this into Barracks") offers. The final text is composed by the server (world_workbench/put.rs); this file only asks
// for a preview, shows it, and sends the GM's choice. chat.js registers its helpers with `wbPutUi.init`.
(function (root) {
  let ctx = null;
  const P = () => root.wbPut;
  const el = (tag, cls, text) => { const e = document.createElement(tag); if (cls) e.className = cls; if (text != null) e.textContent = text; return e; };
  const btn = (label, cls, fn) => { const b = el("button", cls || "wb-paste-btn", label); b.type = "button"; if (fn) b.onclick = fn; return b; };
  const uid = () => "put-" + Date.now().toString(36) + Math.random().toString(36).slice(2, 8);
  const KINDS = ["character", "location", "organization", "creature", "item", "event"];

  function init(c) { ctx = c; }
  const policy = () => P().policyOf(ctx.writePolicy());
  const api = (path) => ctx.api("/put/" + path);

  const t = (s) => (root.ndI18n ? root.ndI18n.t(s) : s);
  // the kind the server reads from a text, chosen in the list unless the GM has picked one
  function preselect(select, text, given) {
    const pick = (k) => { if (k && !select.dataset.picked && Array.from(select.options).some((o) => o.value === k)) select.value = k; };
    select.addEventListener("change", () => { select.dataset.picked = "1"; });
    pick(String(given || "").toLowerCase());
    if (!given) ctx.json("GET", api("entities?q=&hint=" + encodeURIComponent(String(text || "").slice(0, 300)))).then((r) => pick(r.ok && r.data.kind_hint));
  }
  const about = (e) => [e.name, e.summary || e.body].filter(Boolean).join(". ");

  // ── the diff of a preview ──
  function renderPreview(box, p) {
    box.replaceChildren();
    if (!p || p.ok === false) { box.textContent = (p && p.detail) || "No preview."; return; }
    const head = el("div", "wb-put-size", P().sizeLine(p));
    box.appendChild(head);
    (p.warnings || []).forEach((w) => box.appendChild(el("div", "wb-put-warn", "⚠ " + w)));
    if (p.dupes && p.dupes.length) box.appendChild(el("div", "wb-put-warn", "⚠ Looks like an entity the world already has: " + p.dupes.slice(0, 3).map((d) => d.name || d.title || "").filter(Boolean).join(", ") + ". Consider putting the text into it instead."));
    if (p.create) {
      box.appendChild(el("div", "wb-put-fields", "Name: " + p.entity.name));
      box.appendChild(el("div", "wb-put-fields", "Summary: " + (p.entity.summary || "(empty)")));
      const e = p.entity, list = (v) => (Array.isArray(v) ? v.join(", ") : v || "");
      [["Other names", list(e.aliases)], ["Tags", list(e.tags)], ["Folder", e.folder], ["Subtype", e.subtype], ["GM note", e.gm_note]]
        .concat((e.fields || []).map((f) => [f.label, list(f.value)]))
        .forEach(([label, value]) => { if (value) box.appendChild(el("div", "wb-put-fields", t(label) + ": " + value)); });
      box.appendChild(el("div", "wb-put-fields", "Description:"));
    }
    const pre = el("div", "wb-put-diff"); pre.setAttribute("role", "group"); pre.setAttribute("aria-label", "What will change");
    P().diffRows(p.lines).forEach((r) => {
      const d = el("div", "wb-put-line wb-put-" + r.kind);
      d.textContent = (r.kind === "add" ? "+ " : r.kind === "del" ? "− " : r.kind === "eq" ? "  " : "") + r.text;
      pre.appendChild(d);
    });
    if (!(p.lines || []).length) pre.appendChild(el("div", "wb-put-line wb-put-eq", "(nothing)"));
    box.appendChild(pre);
  }

  // ── one put: target, mode, preview, buttons (the policy decides which is the main one) ──
  // opts: {entity: {id, name, kind} | null, create: {name, kind, ...} | null, text, target, mode, heading, onBack, autoWrite}
  function flow(host, opts) {
    // another tab of the Workbench may bring its own page helpers, so that the chat's are left alone
    const use = opts.ctx || ctx;
    const api = (path) => use.api("/put/" + path);
    const policy = () => P().policyOf(use.writePolicy());
    const wrap = el("div", "wb-put-flow");
    const who = opts.entity ? opts.entity.name + " (" + (opts.entity.kind || "") + ")" : "a new entity";
    wrap.appendChild(el("div", "wb-put-title", opts.create ? "Create “" + opts.create.name + "” (" + opts.create.kind + ")" : "Put into " + who));
    const status = el("div", "wb-paste-status"); status.setAttribute("role", "status");
    let target = opts.target || "description", mode = opts.mode || P().defaultMode(target), preview = null, op = uid(), busy = false, written = false;
    const row = el("div", "wb-put-controls");
    const tSel = el("select", "wb-input wb-put-target"); tSel.setAttribute("aria-label", "Where to put it");
    const mSel = el("select", "wb-input wb-put-mode"); mSel.setAttribute("aria-label", "How to put it");
    const fillTargets = (extra) => {
      tSel.replaceChildren();
      P().BASE_TARGETS.filter((t) => !opts.only || opts.only.includes(t.id)).forEach((t) => { const o = el("option", "", t.label); o.value = t.id; tSel.appendChild(o); });
      (opts.only ? [] : extra || []).forEach((f) => { const o = el("option", "", "Field: " + f.label); o.value = "field:" + f.id; tSel.appendChild(o); });
      tSel.value = Array.from(tSel.options).some((o) => o.value === target) ? target : opts.only ? opts.only[0] : "description"; target = tSel.value;
    };
    const fillModes = () => {
      mSel.replaceChildren();
      P().modesFor(target).forEach((m) => { const o = el("option", "", m.label); o.value = m.id; mSel.appendChild(o); });
      mSel.value = Array.from(mSel.options).some((o) => o.value === mode) ? mode : mSel.options[0].value; mode = mSel.value;
    };
    fillTargets(); fillModes();
    if (!opts.create) {
      row.append(tSel, mSel);
      use.json("GET", api("fields/" + opts.entity.id)).then((r) => { if (r.ok && r.data.fields && r.data.fields.length) { fillTargets(r.data.fields); fillModes(); } });
    }
    const box = el("div", "wb-put-preview"); box.setAttribute("aria-live", "polite");
    const actions = el("div", "wb-put-actions");
    const stageB = btn("Stage as draft (GM only)", "wb-paste-btn wb-put-stage");
    const writeB = btn("Write now", "wb-paste-btn wb-put-write");
    const primary = P().primaryAction(policy());
    (primary === "stage" ? stageB : writeB).classList.add("wb-put-main");
    actions.append(primary === "stage" ? stageB : writeB, primary === "stage" ? writeB : stageB);
    // "Replace" keeps hidden blocks; removing them takes this tick, which names how many
    const tickRow = el("label", "wb-put-hidden"); tickRow.hidden = true;
    const tick = el("input"); tick.type = "checkbox";
    const tickText = el("span"); tickText.setAttribute("data-i18n-skip", "");
    tickRow.append(tick, tickText);
    const body = () => {
      const b = { target, mode, text: opts.text, heading: opts.heading || "" };
      if (tick.checked) b.drop_hidden = true;
      if (opts.create) { b.create = opts.create; b.target = opts.create.target || "description"; } else b.entity_id = opts.entity.id;
      return b;
    };
    const setBusy = (on) => { busy = on; [stageB, writeB].forEach((b) => { b.disabled = on || written || !(preview && preview.changed !== false); }); };
    async function refresh() {
      box.textContent = "Reading the entity…"; preview = null; setBusy(true);
      const r = await use.json("POST", api("preview"), body());
      if (!r.ok) { box.textContent = (r.data && r.data.detail) || "Could not preview."; preview = null; setBusy(false); stageB.disabled = writeB.disabled = true; return; }
      preview = r.data; renderPreview(box, preview); setBusy(false);
      tickRow.hidden = !preview.hidden; tickText.textContent = " " + P().hiddenTick(preview.hidden || 0);
      if (opts.autoWrite && !written && preview.changed) { opts.autoWrite = false; go(false); }
    }
    async function go(stageOnly) {
      if (busy || written) return;
      setBusy(true); status.textContent = stageOnly ? "Staging…" : "Writing…";
      const b = Object.assign(body(), { op_id: op, base_hash: preview ? preview.base_hash : "", stage_only: stageOnly });
      const r = await use.json("POST", api("apply"), b);
      if (r.status === 409 && r.data && r.data.changed) {
        // the entity changed after the preview: nothing was written; the new preview is shown
        preview = r.data.preview; renderPreview(box, preview); status.textContent = r.data.detail; op = uid(); setBusy(false); return;
      }
      if (!r.ok) { status.textContent = "Not written: " + ((r.data && r.data.detail) || r.status); setBusy(false); return; }
      const d = r.data;
      status.replaceChildren();
      if (d.noop) { status.textContent = d.detail || "Nothing to change."; setBusy(false); return; }
      written = true; setBusy(false);
      const what = d.created ? "Created “" + d.name + "” (hidden from players)" : (d.label || "Text") + " of " + (d.name || "the entity");
      status.appendChild(document.createTextNode(d.staged ? "Staged as a draft (GM only): " + what + ". " : d.replayed ? "Already written: " + what + ". " : "Written now: " + what + ". "));
      if (d.applied && d.change_id) {
        const u = btn("Undo", "wb-paste-btn wb-put-undo", async () => {
          u.disabled = true;
          const x = await use.json("POST", use.api("/changes/" + d.change_id + "/undo"), {});
          status.textContent = x.ok ? "Undone: the old text is back." : "Could not undo: " + ((x.data && x.data.detail) || x.status);
          if (x.ok) { written = false; op = uid(); refresh(); }
          use.refreshChanges();
        });
        status.appendChild(u);
      }
      const rv = btn("Review in Drafts & Changes", "wb-paste-btn", () => use.openChanges());
      status.appendChild(rv);
      use.refreshChanges();
      if (typeof opts.onDone === "function") opts.onDone(d);
    }
    stageB.onclick = () => go(true);
    writeB.onclick = () => go(false);
    tick.onchange = () => { op = uid(); refresh(); };
    tSel.onchange = () => { tick.checked = false; target = tSel.value; mode = P().defaultMode(target); fillModes(); op = uid(); refresh(); };
    mSel.onchange = () => { tick.checked = false; mode = mSel.value; op = uid(); refresh(); };
    wrap.append(row, box, tickRow, actions, status);
    if (opts.onBack) { const back = btn("← Choose another entity", "wb-paste-btn wb-put-back", opts.onBack); wrap.insertBefore(back, wrap.firstChild.nextSibling); }
    host.appendChild(wrap);
    refresh();
    return wrap;
  }

  // ── the picker inside a block's "Put into…" panel ──
  // the new entity the block belongs to, when the answer holds more than one
  function createPayload(all, field, text) {
    const groups = P().groupBlocks((all || []).filter((b) => b.text));
    const mine = groups.find((g) => g.some((b) => b.field === field && b.text === text)) || groups[0] || [];
    return P().createOf(P().entityOf(mine));
  }
  function panel(block, all, field) {
    const old = block.querySelector(".wb-paste-put");
    if (old) { old.remove(); return; }
    const text = ((all || []).find((b) => b.field === field) || {}).text || (block.querySelector(".wb-paste-text") || {}).textContent || "";
    const target = P().targetFor(field);
    const pn = el("div", "wb-paste-put");
    const search = el("input", "wb-input"); search.type = "search"; search.placeholder = "Find an entity to put it into…"; search.setAttribute("aria-label", "Find an entity");
    const list = el("div", "wb-paste-results");
    const stage = el("div", "wb-put-stage-host");
    pn.append(search, list, stage);
    block.appendChild(pn);
    const pol = el("div", "wb-sub wb-put-policy", "Workbench may write: " + P().POLICY_LABELS[policy()] + ". Nothing is written before you see the change."); pn.insertBefore(pol, search);
    const showList = () => { stage.replaceChildren(); list.hidden = false; search.hidden = false; };
    const choose = (e) => { list.hidden = true; search.hidden = true; stage.replaceChildren(); flow(stage, { entity: e, text, target, onBack: showList, autoWrite: policy() === "auto" }); };
    const newForm = () => {
      list.hidden = true; search.hidden = true; stage.replaceChildren();
      const f = el("div", "wb-paste-newname");
      const name = el("input", "wb-input"); name.type = "text"; name.placeholder = "Name of the new entity"; name.setAttribute("aria-label", "Name of the new entity"); name.value = createPayload(all, field, text).name || "";
      const kind = el("select", "wb-input"); kind.setAttribute("aria-label", "Kind of the new entity");
      (ctx.kinds() || KINDS).forEach((k) => { const o = el("option", "", k); o.value = k; kind.appendChild(o); });
      preselect(kind, about(createPayload(all, field, text)), P().entityOf(all || []).kind);
      const go = btn("Preview", "wb-paste-btn", () => {
        const n = name.value.trim(); if (!n) { name.focus(); return; }
        f.remove();
        const payload = createPayload(all, field, text);
        if (field !== "name" && !Object.keys(payload).some((k) => k !== "name")) payload.body = text;
        payload.name = n; payload.kind = kind.value;
        flow(stage, { create: Object.assign({ target: "description" }, payload), text: payload.body || "", onBack: () => { showList(); }, autoWrite: policy() === "auto" });
      });
      f.append(name, kind, go); stage.appendChild(f); name.focus();
      stage.appendChild(btn("← Choose an entity instead", "wb-paste-btn", showList));
    };
    let timer = null, seq = 0;
    const fill = async () => {
      const mine = ++seq;
      const q = search.value.trim();
      const r = await ctx.json("GET", api("entities?q=" + encodeURIComponent(q) + "&chat_id=" + (ctx.chatId() || 0) + "&hint=" + encodeURIComponent(text.slice(0, 1500))));
      if (mine !== seq) return;
      list.replaceChildren();
      const nb = el("button", "wb-paste-opt wb-paste-new", "＋ New entity from this text"); nb.type = "button"; nb.onclick = newForm; list.appendChild(nb);
      const es = (r.ok && r.data.entities) || [];
      es.forEach((e) => {
        const b = el("button", "wb-paste-opt"); b.type = "button"; b.dataset.entity = String(e.id);
        b.appendChild(el("strong", "", P().rowLabel(e)));
        const badge = P().badgeOf(e); if (badge) b.appendChild(el("span", "wb-put-badge", badge));
        if (e.summary) b.appendChild(el("span", "wb-put-sum", e.summary));
        b.onclick = () => choose(e);
        list.appendChild(b);
      });
      if (!es.length && q) list.appendChild(el("div", "wb-sub", "No entity is called “" + q + "”."));
    };
    search.oninput = () => { clearTimeout(timer); timer = setTimeout(fill, 150); };
    fill();
  }

  // ── bulk: tick blocks, put each into its entity / create all, one report, undo all ──
  function decorate(log) {
    log.querySelectorAll(".wb-msg-assistant").forEach((msg) => {
      const blocks = Array.from(msg.querySelectorAll(".wb-paste")).filter((b) => b.querySelector(".wb-paste-actions"));
      if (!blocks.length || msg.querySelector(".wb-put-bulkbar")) return;
      const bar = el("div", "wb-put-bulkbar"); bar.hidden = true;
      const count = el("span", "wb-put-count");
      const each = btn("Put into entities…", "wb-paste-btn wb-put-each");
      const all = btn("Create new entities…", "wb-paste-btn wb-put-all");
      const clear = btn("Clear", "wb-paste-btn", () => { blocks.forEach((b) => { b.querySelector(".wb-put-pick").checked = false; }); sync(); });
      const host = el("div", "wb-put-bulkhost");
      bar.append(count, each, all, clear);
      const ticked = () => blocks.filter((b) => b.querySelector(".wb-put-pick").checked);
      const sync = () => { const n = ticked().length; bar.hidden = n === 0; count.textContent = n + " selected"; if (!n) host.replaceChildren(); };
      blocks.forEach((b, i) => {
        const lab = el("label", "wb-put-pickl"); const cb = el("input", "wb-put-pick"); cb.type = "checkbox"; cb.setAttribute("aria-label", "Select this block for a bulk put");
        lab.append(cb, document.createTextNode(" Select"));
        b.querySelector(".wb-paste-actions").insertBefore(lab, b.querySelector(".wb-paste-actions").firstChild);
        cb.onchange = sync;
      });
      const items = () => ticked().map((b) => ({ field: b.dataset.field, text: (b.querySelector(".wb-paste-text") || {}).textContent || "", label: (b.querySelector(".wb-paste-label") || {}).textContent || b.dataset.field }));
      each.onclick = () => bulkEach(host, items());
      all.onclick = () => bulkCreate(host, items());
      msg.appendChild(bar); msg.appendChild(host);
    });
  }

  function reportView(host, rep, names, label) {
    host.replaceChildren();
    const r = el("div", "wb-put-report"); r.setAttribute("role", "status");
    r.appendChild(el("p", "wb-put-reportline", P().bulkLine(rep)));
    const ul = el("ul", "");
    (rep.results || []).forEach((x) => ul.appendChild(el("li", x.ok === false ? "wb-put-bad" : "", P().itemLine(x, names))));
    r.appendChild(ul);
    const ids = rep.change_ids || [];
    if (ids.length) {
      const u = btn("Undo all (" + ids.length + ")", "wb-paste-btn wb-put-undoall", async () => {
        u.disabled = true; let done = 0, refused = 0;
        for (const id of P().undoOrder(ids)) { const x = await ctx.json("POST", ctx.api("/changes/" + id + "/undo"), {}); if (x.ok) done++; else refused++; }
        r.appendChild(el("p", "wb-put-reportline", P().undoLine(done, refused)));
        ctx.refreshChanges();
      });
      r.appendChild(u);
    }
    r.appendChild(btn("Review in Drafts & Changes", "wb-paste-btn", () => ctx.openChanges()));
    host.appendChild(r);
    ctx.refreshChanges();
  }

  async function entityChoices(q, hint) {
    const r = await ctx.json("GET", api("entities?q=" + encodeURIComponent(q) + "&chat_id=" + (ctx.chatId() || 0) + "&hint=" + encodeURIComponent(hint.slice(0, 1500))));
    return (r.ok && r.data.entities) || [];
  }
  const snippet = (it) => it.label + ": " + it.text.replace(/\s+/g, " ").slice(0, 70);

  // a search box over every entity of the world and the list it fills
  async function entityPicker(label, hint, wanted) {
    const search = el("input", "wb-input wb-put-search"); search.type = "search"; search.placeholder = "Search all entities…"; search.setAttribute("aria-label", "Search all entities for " + label);
    const sel = el("select", "wb-input"); sel.setAttribute("aria-label", "Entity for " + label);
    let seq = 0, timer = null;
    const fill = async () => {
      const mine = ++seq;
      const q = search.value.trim();
      const choices = await entityChoices(q, hint);
      if (mine !== seq) return;
      const kept = sel.value ? sel.selectedOptions[0] : null;
      sel.replaceChildren();
      const none = el("option", "", choices.length || !q ? "— choose an entity —" : "No entity found"); none.value = ""; sel.appendChild(none);
      choices.forEach((e) => { const o = el("option", "", P().rowLabel(e) + (P().badgeOf(e) ? " (" + P().badgeOf(e) + ")" : "")); o.value = String(e.id); o.dataset.name = e.name; sel.appendChild(o); });
      // a search shows its best match chosen; emptying it keeps what was chosen
      const first = q ? choices[0] : choices.find((e) => wanted && e.name.toLowerCase() === wanted.toLowerCase()) || (wanted ? null : choices.find((e) => e.named || e.about));
      if (first) sel.value = String(first.id);
      else if (!q && kept) { if (!choices.some((e) => String(e.id) === kept.value)) sel.appendChild(kept); sel.value = kept.value; }
    };
    search.oninput = () => { clearTimeout(timer); timer = setTimeout(fill, 200); };
    await fill();
    return { search, sel };
  }

  async function bulkEach(host, items) {
    host.replaceChildren(el("div", "wb-sub", "Finding the entities…"));
    const t = el("div", "wb-put-bulk");
    t.appendChild(el("div", "wb-put-title", "Put the ticked blocks into entities"));
    const rows = [];
    for (const group of P().groupBlocks(items)) {
      const name = P().entityOf(group.filter((it) => it.field === "name")).name;
      const row = el("div", "wb-put-bulkrow");
      if (name) row.appendChild(el("strong", "wb-put-bulklabel", name));
      const picker = await entityPicker(name || group[0].label, group.map((it) => it.text).join("\n"), name);
      row.append(picker.search, picker.sel);
      group.forEach((it) => {
        const mode = el("select", "wb-input"); mode.setAttribute("aria-label", "How to put " + it.label);
        const add = (value, label) => { const o = el("option", "", label); o.value = value; mode.appendChild(o); };
        if (it.field === "name") {
          // a name is not changed unless that is asked for
          add("", "Keep the current name"); add("name replace", "Rename"); add("aliases after", "Add as another name");
        } else {
          const target = P().targetFor(it.field);
          P().modesFor(target).forEach((m) => add(target + " " + m.id, m.label));
          mode.value = target + " " + P().defaultMode(target);
        }
        row.append(el("div", "wb-put-bulklabel", snippet(it)), mode);
        rows.push({ it, sel: picker.sel, mode });
      });
      t.appendChild(row);
    }
    const status = el("div", "wb-paste-status"); status.setAttribute("role", "status");
    const go = btn("Write them", "wb-paste-btn wb-put-main", async () => {
      const picked = rows.filter((r) => r.sel.value && r.mode.value);
      if (!picked.length) { status.textContent = "Choose an entity and what to do for at least one block."; return; }
      go.disabled = true; status.textContent = "Writing…";
      const group = uid();
      const names = picked.map((r) => r.sel.selectedOptions[0].dataset.name || "");
      const rep = await ctx.json("POST", api("bulk"), { group, items: picked.map((r, i) => { const [target, mode] = r.mode.value.split(" "); return { entity_id: +r.sel.value, target, mode, text: r.it.text, op_id: group + "-" + i }; }) });
      if (!rep.ok) { status.textContent = (rep.data && rep.data.detail) || "Could not write."; go.disabled = false; return; }
      reportView(host, rep.data, names);
    });
    t.append(go, status);
    host.replaceChildren(t);
  }

  function bulkCreate(host, items) {
    const wrap = el("div", "wb-put-bulk");
    wrap.appendChild(el("div", "wb-put-title", "Create new entities from the ticked blocks"));
    const rows = P().groupBlocks(items).map((group) => {
      const e = P().entityOf(group);
      const row = el("div", "wb-put-bulkrow");
      group.forEach((it) => row.appendChild(el("div", "wb-put-bulklabel", snippet(it))));
      const name = el("input", "wb-input"); name.type = "text"; name.placeholder = "Name"; name.setAttribute("aria-label", "Name of the new entity"); name.value = e.name;
      const kind = el("select", "wb-input"); kind.setAttribute("aria-label", "Kind of the new entity");
      (ctx.kinds() || KINDS).forEach((k) => { const o = el("option", "", k); o.value = k; kind.appendChild(o); });
      preselect(kind, about(e), e.kind);
      row.append(name, kind); wrap.appendChild(row);
      return { e, name, kind };
    });
    const status = el("div", "wb-paste-status"); status.setAttribute("role", "status");
    const go = btn("Create", "wb-paste-btn wb-put-main", async () => {
      const bad = rows.find((r) => !r.name.value.trim());
      if (bad) { status.textContent = "Every new entity needs a name."; bad.name.focus(); return; }
      go.disabled = true; status.textContent = "Creating…";
      const group = uid();
      const rep = await ctx.json("POST", api("bulk"), { group, items: rows.map((r, i) => ({ create: Object.assign(P().createOf(r.e), { name: r.name.value.trim(), kind: r.kind.value }), target: "description", text: "", op_id: group + "-" + i })) });
      if (!rep.ok) { status.textContent = (rep.data && rep.data.detail) || "Could not create."; go.disabled = false; return; }
      reportView(host, rep.data, rows.map((r) => r.name.value.trim()));
    });
    wrap.append(go, status);
    host.replaceChildren(wrap);
  }

  // ── the composer shortcut: a card in the chat, never a silent write (unless the project auto-applies, which keeps Undo) ──
  async function card(intent, text, field) {
    const c = el("div", "wb-msg wb-msg-assistant wb-put-card"); c.setAttribute("role", "group");
    const body = el("div", "wb-put-cardbody");
    c.appendChild(el("div", "wb-summary-title", intent.type === "create" ? "✋ Create an entity from the last answer?" : "✋ Put the last answer into an entity?"));
    c.appendChild(body); c.appendChild(el("p", "wb-sub", "Nothing is written until you confirm below (" + P().POLICY_LABELS[policy()] + ")."));
    const cancel = btn("Cancel", "wb-paste-btn", () => c.remove()); c.appendChild(cancel);
    const target = intent.target || P().targetFor(field);
    if (intent.type === "create") {
      const name = intent.name || "";
      const nameIn = el("input", "wb-input"); nameIn.type = "text"; nameIn.placeholder = "Name of the new " + intent.kind; nameIn.value = name; nameIn.setAttribute("aria-label", "Name of the new entity");
      const go = btn("Preview", "wb-paste-btn wb-put-main", () => {
        const n = nameIn.value.trim(); if (!n) { nameIn.focus(); return; }
        body.replaceChildren(); flow(body, { create: { name: n, kind: intent.kind, target: "description" }, text, autoWrite: policy() === "auto" });
      });
      body.append(el("p", "", "As a new " + intent.kind + " called:"), nameIn, go);
      return c;
    }
    body.appendChild(el("p", "", "Looking for “" + intent.name + "”…"));
    const r = await ctx.json("GET", api("entities?q=" + encodeURIComponent(intent.name) + "&chat_id=" + (ctx.chatId() || 0) + "&hint=" + encodeURIComponent(text.slice(0, 1500))));
    const found = (r.ok && r.data.entities) || [];
    const one = P().pickOne(found, intent.name);
    body.replaceChildren();
    const open = (e) => { body.replaceChildren(); flow(body, { entity: e, text, target, mode: intent.mode || "", autoWrite: policy() === "auto" }); };
    if (one) { open(one); return c; }
    if (!found.length) {
      body.appendChild(el("p", "", "No entity is called “" + intent.name + "”."));
      body.appendChild(btn("Create it as a new entity…", "wb-paste-btn", () => { body.replaceChildren(); const nm = el("input", "wb-input"); nm.value = intent.name; nm.setAttribute("aria-label", "Name of the new entity"); const k = el("select", "wb-input"); k.setAttribute("aria-label", "Kind"); (ctx.kinds() || KINDS).forEach((x) => { const o = el("option", "", x); o.value = x; k.appendChild(o); }); body.append(nm, k, btn("Preview", "wb-paste-btn wb-put-main", () => { body.replaceChildren(); flow(body, { create: { name: nm.value.trim() || intent.name, kind: k.value, target: "description" }, text, autoWrite: false }); })); }));
      return c;
    }
    body.appendChild(el("p", "", "Which one did you mean?"));
    found.slice(0, 6).forEach((e) => { const b = el("button", "wb-paste-opt"); b.type = "button"; b.dataset.entity = String(e.id); b.textContent = P().rowLabel(e); b.onclick = () => open(e); body.appendChild(b); });
    return c;
  }

  const api2 = { init, panel, flow, decorate, card };
  root.wbPutUi = api2;
})(typeof window !== "undefined" ? window : globalThis);
