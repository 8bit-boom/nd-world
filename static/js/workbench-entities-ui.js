"use strict";
// The Entities tab (docs/ENTITIES_TAB_PLAN.md): drawing and events. The page's markup is assets/templates/workbench/_entities.html, the logic
// (save queue, conflicts, the unsaved copy) is workbench-entities.js. Everything the GM wrote is put into the page as text, never as HTML; the preview's HTML
// comes from the server's entity renderer.
(function (root) {
  if (typeof document === "undefined") return;
  const E = () => root.wbEnt;
  const $ = (id) => document.getElementById(id);
  const t = (s, vars) => String(root.ndI18n ? root.ndI18n.t(s) : s).replace(/\{(\w+)\}/g, (m, k) => (vars && vars[k] != null ? vars[k] : m));
  const el = (tag, cls, text) => { const e = document.createElement(tag); if (cls) e.className = cls; if (text != null) e.textContent = text; return e; };
  const btn = (label, fn, cls) => { const b = el("button", cls || "new-chat-btn", t(label)); b.type = "button"; b.onclick = fn; return b; };
  // the GM's own words: the translator leaves them alone
  const own = (node) => { node.setAttribute("data-i18n-skip", ""); return node; };

  // inputs that hold a field as it is
  const PLAIN = { name: "wb-ent-name", aliases: "wb-ent-aliases", summary: "wb-ent-summary", body: "wb-ent-body", tags: "wb-ent-tags", gm_note: "wb-ent-gm-note", folder: "wb-ent-folder" };
  const STATUS = { saved: "Saved", saving: "Saving…", waiting: "Saving…", retry: "Not saved, trying again", conflict: "Changed on another device", refused: "Not saved", stopped: "Not saved" };
  const KEY = (pid) => "wb-ent-open-" + pid;

  let pid = 0, world = { kinds: [], templates: [], default_templates: {}, folders: [] };
  let draft = null, queue = null, ready = Promise.resolve();
  let previewTimer = null, previewSeq = 0, searchTimer = null, searchSeq = 0, opening = 0, wired = false;
  // the AI's part of the tab (workbench-entities-ai.js)
  let ai = null;
  // the Questions step (workbench-entities-ask.js)
  let questions = null;
  // the Ideas step (workbench-entities-ideas.js)
  let ideas = null;
  // editing an entity that exists (workbench-entities-edit.js)
  let editor = null;
  // the entries the draft reads (workbench-entities-focus.js)
  let focus = null;
  const editing = () => !!(draft && draft.target_id);

  const api = (path) => "/api/ai/projects/" + pid + path;
  async function call(method, path, body) {
    try {
      const r = await fetch(api(path), { method, credentials: "same-origin", headers: body ? { "Content-Type": "application/json" } : {}, body: body ? JSON.stringify(body) : undefined });
      const data = await r.json().catch(() => ({}));
      return { status: r.status, ok: r.ok, data };
    } catch (e) { return { status: 0, ok: false, data: {} }; }
  }
  const store = () => { try { return root.localStorage; } catch (e) { return null; } };
  const remember = (did) => { try { if (did) localStorage.setItem(KEY(pid), String(did)); else localStorage.removeItem(KEY(pid)); } catch (e) { /* private window */ } };
  const remembered = () => { try { return Number(localStorage.getItem(KEY(pid))) || 0; } catch (e) { return 0; } };
  const copyKey = () => "wb-ent-unsaved-" + pid + "-" + draft.id;

  const kindOf = (id) => world.kinds.find((k) => k.id === id);
  const kindLabel = (id) => { const k = kindOf(id); return k ? k.icon + " " + t(k.label) : id || ""; };

  // ── the start of the tab ──
  async function loadList() {
    const r = await call("GET", "/entity-drafts");
    if (!r.ok) { $("wb-ent-start-msg").textContent = t(r.data.detail || "Could not load the drafts"); return null; }
    world = r.data;
    drawList(r.data.drafts || [], r.data.made || []);
    return r.data;
  }
  function drawList(drafts, made) {
    const list = $("wb-ent-list");
    list.replaceChildren();
    drafts.forEach((d) => {
      const li = el("li", "wb-ent-row");
      const edit = !!d.target_id;
      const name = edit ? d.target_name || d.name : d.name || d.idea;
      const open = btn("", () => openDraft(d.id), "new-chat-btn wb-ent-open-row");
      const title = el("strong", "", name || t("Untitled draft"));
      if (name) own(title);
      const state = !edit ? "" : d.pending ? t("Changes waiting: {n}", { n: d.pending }) : d.saved ? t("Saved") : t("No changes yet");
      const meta = el("span", "wb-sub", [edit ? t("Editing") : "", state, kindLabel(d.kind), t({ idea: "Idea", questions: "Questions", ideas: "Ideas for it", form: "Form", preview: "Preview" }[d.step] || "Form"), new Date(d.updated_at * 1000).toLocaleString()].filter(Boolean).join(" · "));
      open.append(title, meta);
      const del = btn("Delete", async () => {
        if (!root.confirm(t("Delete the draft “{name}”? This cannot be undone.", { name: name || t("Untitled draft") }))) return;
        const r = await call("POST", "/entity-drafts/" + d.id + "/delete", {});
        if (!r.ok) { $("wb-ent-start-msg").textContent = t(r.data.detail || "Could not delete the draft"); return; }
        if (remembered() === d.id) remember(0);
        loadList();
      }, "new-chat-btn wb-ent-del");
      li.append(open, del, el("span", "wb-ent-warn", t(edit ? "⚠ Deleting this draft cannot be undone. The entity itself is not touched." : "⚠ Deleting a draft cannot be undone. Entities already made are not touched.")));
      list.appendChild(li);
    });
    if (!drafts.length) list.appendChild(el("li", "wb-sub", t("Nothing in progress.")));
    const done = $("wb-ent-made");
    done.replaceChildren();
    made.forEach((m) => {
      const li = el("li", "wb-ent-row");
      const what = el("span", "wb-ent-what");
      what.append(own(el("strong", "", m.name)), el("span", "wb-sub", kindLabel(m.kind)));
      const a = el("a", "new-chat-btn", t("Open"));
      a.href = m.url;
      li.append(what, a);
      done.appendChild(li);
    });
    if (!made.length) done.appendChild(el("li", "wb-sub", t("Nothing made yet.")));
  }

  function showStart() {
    leave();
    $("wb-ent-editor").hidden = true;
    $("wb-ent-start").hidden = false;
    loadList();
  }
  // the editor is closed: what is unsaved is sent on its way (and stays in this browser until the server has it)
  function leave() {
    clearTimeout(previewTimer);
    if (ai) ai.leave();
    if (editor) editor.leave();
    if (queue) { const q = queue; persist(q, copyKey()); q.flush().then(() => q.stop()); }
    queue = null; draft = null;
  }

  // ── one draft ──
  async function openDraft(did) {
    const mine = ++opening;
    leave();
    const r = await call("GET", "/entity-drafts/" + did);
    if (mine !== opening) return;
    if (!r.ok) { remember(0); showStart(); $("wb-ent-start-msg").textContent = t(r.data.detail || "Could not open the draft"); return; }
    show(r.data.draft);
  }

  function show(d) {
    draft = d;
    remember(d.id);
    $("wb-ent-start-msg").textContent = "";
    $("wb-ent-start").hidden = true;
    $("wb-ent-editor").hidden = false;
    const done = d.status === "created";
    $("wb-ent-work").hidden = done;
    $("wb-ent-done").hidden = !done;
    $("wb-ent-restore").hidden = true;
    $("wb-ent-saved").textContent = "";
    if (done) { drawDone(d); return; }
    const did = d.id, key = copyKey();
    let q = null;
    q = queue = E().createQueue(d, {
      send: async (body) => {
        const r = await call("POST", "/entity-drafts/" + did, body);
        if (r.ok) return r.data;
        return { ok: false, fatal: r.status === 404 || r.status === 409, detail: r.data.detail };
      },
      changed: () => {
        if (!q) return;
        if (queue === q) { persist(q, key); drawStatus(); drawIssues(); drawBar(); ai.draw(); }
        else if (!draft || draft.id !== did) persist(q, key); // closed meanwhile: what the server has no longer needs its copy
      },
      saved: (answer) => {
        if (queue !== q) return;
        if (answer.checks) draft.checks = answer.checks;
        if (answer.offers) { draft.offers = answer.offers; draft.undo = answer.undo; }
        if (answer.edit) { draft.edit = answer.edit; editor.draw(); drawIssues(); drawBar(); }
        drawWarnings(); ai.draw(); schedulePreview();
      },
    });
    q.offer = store() ? E().restorable(E().readCopy(store(), key), d) : null; // text of this device the server never got
    $("wb-ent-restore").hidden = !q.offer;
    $("wb-ent-ask").hidden = true;
    $("wb-ent-search").value = "";
    $("wb-ent-found").replaceChildren();
    fill();
    questions.open();
    ideas.open();
    editor.open();
    focus.open();
    ai.open();
    showStep(queue.step());
  }

  // the draft as the server has it now (a step wrote into it, a suggestion was used, another device saved): unsaved typing stays
  function adopt(fresh) {
    if (!draft || !queue || fresh.id !== draft.id) return;
    if (fresh.status !== draft.status) { show(fresh); return; }
    draft.checks = fresh.checks;
    draft.offers = fresh.offers;
    draft.undo = fresh.undo;
    draft.run = fresh.run;
    draft.ask = fresh.ask;
    draft.ideas = fresh.ideas;
    draft.edit = fresh.edit;
    draft.primary = fresh.primary;
    draft.look = fresh.look;
    focus.draw();
    const changed = queue.merge(fresh);
    if (changed.length) { fill(changed); schedulePreview(0); }
    else drawWarnings();
    drawAlso();
    editor.draw();
    drawIssues(); drawBar();
    ai.draw();
  }

  function persist(q, key) {
    if (!store()) return;
    const copy = q.copy();
    // what is still on offer is not lost by typing on
    if (q.offer) { copy.set = Object.assign({}, q.offer.set, copy.set); if (copy.idea == null && q.offer.idea != null) copy.idea = q.offer.idea; }
    E().writeCopy(store(), key, copy);
  }

  function options(select, list, value) {
    select.replaceChildren();
    list.forEach(([v, label, mine]) => { const o = el("option", "", label); o.value = v; if (mine) own(o); select.appendChild(o); });
    select.value = value;
  }
  function drawKinds() {
    const kind = queue.value("kind") || "";
    const list = world.kinds.map((k) => [k.id, k.icon + " " + t(k.label)]);
    options($("wb-ent-kind"), [["", t("Choose a kind")]].concat(list), kind);
    options($("wb-ent-idea-kind"), [["", t("Choose later")]].concat(list), kind);
  }
  function drawSubtype() {
    const slot = $("wb-ent-subtype-slot");
    const kind = kindOf(queue.value("kind"));
    const subs = (kind && kind.subtypes) || [];
    const value = queue.value("subtype") || "";
    let input;
    if (subs.length) {
      input = el("select", "wb-input");
      const known = subs.find((s) => s.toLowerCase() === value.toLowerCase());
      // a subtype the entity already has stays visible, listed or not
      const extra = editing() && value && !known ? [[value, value, true]] : [];
      options(input, [["", "—"]].concat(subs.map((s) => [s, s]), extra), known || (extra.length ? value : ""));
    } else {
      input = el("input", "wb-input");
      input.type = "text"; input.maxLength = 64; input.value = value;
    }
    input.id = "wb-ent-subtype";
    input.oninput = input.onchange = () => queue.set("subtype", input.value);
    slot.replaceChildren(input);
  }
  const templatesFor = (kind) => world.templates.filter((x) => !x.kind || x.kind === kind);
  function templateNow() {
    const kind = queue.value("kind") || "";
    const fit = templatesFor(kind);
    const chosen = queue.value("template_id");
    if (chosen === 0) return null;
    return fit.find((x) => x.id === chosen) || fit.find((x) => x.id === world.default_templates[kind]) || null;
  }
  function drawTemplate() {
    const tpl = templateNow();
    const fit = templatesFor(queue.value("kind") || "");
    $("wb-ent-template-box").hidden = !fit.length;
    options($("wb-ent-template"), [["0", t("No template")]].concat(fit.map((x) => [String(x.id), x.name, true])), tpl ? String(tpl.id) : "0");
    const box = $("wb-ent-fields");
    box.querySelectorAll(".wb-ent-tfield").forEach((n) => n.remove());
    const values = queue.value("fields") || {};
    (tpl ? tpl.fields : []).forEach((f, i) => {
      const wrap = el("div", "wb-ent-tfield");
      wrap.dataset.field = "tf:" + f.id;
      const id = "wb-ent-tf-" + i;
      const label = own(el("label", "", f.label));
      wrap.appendChild(label);
      if (f.type === "list") {
        wrap.appendChild(el("p", "wb-sub", t("Edit this on the entity page after creating.")));
      } else {
        label.htmlFor = id;
        const now = values[f.id] == null ? "" : String(values[f.id]);
        let input;
        if (f.type === "select") {
          input = el("select", "wb-input");
          const list = [["", "—"]].concat((f.options || []).map((o) => [o, o, true]));
          if (now && !(f.options || []).includes(now)) list.push([now, now, true]);
          options(input, list, now);
        } else {
          input = el(f.type === "textarea" || f.type === "longtext" ? "textarea" : "input", "wb-input");
          if (f.type === "number") input.inputMode = "decimal";
          input.value = now;
          input.maxLength = 4000;
        }
        input.id = id;
        input.dataset.templateField = f.id;
        input.oninput = input.onchange = () => queue.set("fields", Object.assign({}, queue.value("fields") || {}, { [f.id]: input.value }));
        wrap.appendChild(input);
      }
      box.insertBefore(wrap, box.querySelector(".wb-ent-issue"));
    });
  }
  function drawRelations() {
    const list = $("wb-ent-relations");
    list.replaceChildren();
    (queue.value("relations") || []).forEach((r, i) => {
      const li = el("li", "wb-ent-row wb-ent-rel");
      const name = own(el("a", "wb-ent-relname", r.to || "#" + r.to_id));
      name.href = "/entity/" + r.to_id; name.target = "_blank"; name.rel = "noopener";
      const type = el("input", "wb-input");
      type.type = "text"; type.maxLength = 64; type.value = r.type || "";
      type.placeholder = t("How are they connected?");
      type.setAttribute("aria-label", t("Relation to {name}", { name: r.to || "" }));
      type.oninput = () => queue.set("relations", (queue.value("relations") || []).map((x, j) => (j === i ? Object.assign({}, x, { type: type.value }) : x)));
      const del = btn("Remove", () => { queue.set("relations", (queue.value("relations") || []).filter((x, j) => j !== i)); drawRelations(); });
      li.append(name, type, del);
      list.appendChild(li);
    });
  }
  // names the writing connects to that the world does not have: each can get a draft of its own
  function drawAlso() {
    const box = $("wb-ent-also");
    const list = (draft && draft.ideas && draft.ideas.also) || [];
    box.hidden = !list.length;
    box.replaceChildren();
    const act = async (body) => {
      const r = await call("POST", "/entity-drafts/" + draft.id + "/idea", body);
      if (!r.ok) { $("wb-ent-saved").textContent = t(r.data.detail || "Could not do that"); return; }
      adopt(r.data.draft);
      if (typeof root.loadProjectChanges === "function") root.loadProjectChanges(pid);
    };
    list.forEach((a) => {
      const li = el("div", "wb-ent-row");
      const name = own(el("span", "", a.name + (a.type ? " (" + a.type + ")" : "")));
      if (a.drafted) li.append(name, el("span", "wb-sub", t("Draft made: connected when both exist.")));
      else li.append(name, btn("Also make a draft", () => act({ action: "also", index: a.i })), btn("Dismiss", () => act({ action: "dismiss", to: "also", index: a.i })));
      box.appendChild(li);
    });
  }
  async function search() {
    const q = $("wb-ent-search").value.trim();
    const box = $("wb-ent-found");
    const mine = ++searchSeq;
    if (!q) { box.replaceChildren(); return; }
    const r = await call("GET", "/put/entities?q=" + encodeURIComponent(q));
    if (mine !== searchSeq || !queue) return;
    const have = new Set((queue.value("relations") || []).map((x) => x.to_id));
    const found = ((r.ok && r.data.entities) || []).filter((e) => !have.has(e.id)).slice(0, 8);
    box.replaceChildren();
    found.forEach((e) => {
      const b = btn("", () => {
        const now = queue.value("relations") || [];
        if (now.length >= 12) { box.replaceChildren(el("p", "wb-sub", t("That is the most connections an entity can start with."))); return; }
        queue.set("relations", now.concat([{ to_id: e.id, to: e.name, type: "" }]));
        $("wb-ent-search").value = "";
        box.replaceChildren();
        drawRelations();
      });
      own(b).textContent = kindLabel(e.kind) + " · " + e.name;
      box.appendChild(b);
    });
    if (!found.length) box.appendChild(el("p", "wb-sub", t("No entity found.")));
  }

  // put the queue's values into the form (`only`: just these fields, after a merge or a conflict)
  function fill(only) {
    const want = (k) => !only || only.includes(k);
    Object.keys(PLAIN).forEach((k) => {
      const input = $(PLAIN[k]);
      if (!want(k)) return;
      const v = queue.value(k) == null ? "" : String(queue.value(k));
      if (input.value !== v) { input.value = v; if (input.dataset.fmtReady) input.dispatchEvent(new Event("input")); } // the toolbar redraws its picture strip
    });
    if (want("idea")) $("wb-ent-idea-box").value = queue.idea();
    if (want("visible")) $("wb-ent-visible").checked = queue.value("visible") === true;
    if (want("kind")) { drawKinds(); drawSubtype(); }
    else if (want("subtype")) drawSubtype();
    if (want("kind") || want("template_id") || want("fields")) drawTemplate();
    if (want("relations")) drawRelations();
    drawAlso();
    if (editor) editor.draw();
    if (ai) ai.draw(true);
    const folders = $("wb-ent-folders");
    folders.replaceChildren(...world.folders.map((f) => { const o = el("option"); o.value = f; return o; }));
    drawStatus(); drawIssues(); drawBar(); drawWarnings();
  }

  function drawStatus() {
    if (!queue) return;
    const s = queue.status();
    const line = $("wb-ent-saved");
    const text = s === "stopped" ? t(queue.stoppedWhy()) : t(STATUS[s]);
    if (line.textContent !== text) line.textContent = text;
    line.classList.toggle("wb-ent-bad", s === "retry" || s === "conflict" || s === "refused" || s === "stopped");
  }
  function drawIssues() {
    if (!queue) return;
    $("wb-ent").querySelectorAll(".wb-ent-issue").forEach((n) => n.remove());
    const at = (k) => $("wb-ent").querySelector('.wb-ent-field[data-field="' + k + '"]');
    Object.keys(queue.conflicts()).forEach((k) => {
      const box = at(k);
      if (!box) return;
      const theirs = queue.conflicts()[k].v;
      const note = el("div", "wb-ent-issue");
      note.append(el("span", "", t("Changed on another device")), own(el("blockquote", "", typeof theirs === "string" ? theirs.slice(0, 600) : JSON.stringify(theirs))),
        btn("Keep mine", () => queue.keepMine(k)), btn("Take theirs", () => { queue.takeTheirs(k); fill([k]); schedulePreview(); }));
      box.appendChild(note);
    });
    Object.keys(queue.errors()).forEach((k) => {
      const box = at(k);
      if (box) box.appendChild(el("div", "wb-ent-issue", t(queue.errors()[k])));
    });
    if (editor) editor.issues();
  }
  function drawWarnings() {
    const list = $("wb-ent-warnings");
    const checks = (draft && draft.checks) || {};
    const lines = (checks.warnings || []).concat((checks.gone_relations || []).map((r) => t("A connected entity no longer exists: {name}. Remove that connection.", { name: r.to })));
    list.replaceChildren(...lines.map((w) => el("li", "", "⚠ " + w)));
  }
  function drawBar() {
    if (!queue) return;
    if (editing()) { editor.bar(); return; }
    const v = queue.values();
    const need = E().missing(v);
    let line;
    if (need.length) {
      line = need.length === 2 ? t("Still needed: a name and a kind.") : need[0] === "name" ? t("Still needed: a name.") : t("Still needed: a kind.");
    } else {
      const bits = [t("One new entity: {kind}.", { kind: (kindOf(v.kind) && t(kindOf(v.kind).label)) || v.kind }), t(v.visible === true ? "Visible to players." : "Hidden from players.")];
      const links = (v.relations || []).length;
      if (links) bits.push(t("Connections: {n}.", { n: links }));
      if (String(v.gm_note || "").trim()) bits.push(t("With a GM note."));
      line = bits.join(" ");
    }
    if ($("wb-ent-line").textContent !== line) $("wb-ent-line").textContent = line;
  }

  // ── steps and preview ──
  const wide = () => root.matchMedia && root.matchMedia("(min-width: 901px)").matches;
  function showStep(step) {
    const s = ["idea", "questions", "ideas", "preview"].includes(step) ? step : "form";
    $("wb-ent").querySelectorAll("[data-ent-step]").forEach((b) => b.setAttribute("aria-selected", String(b.dataset.entStep === s)));
    $("wb-ent-idea").hidden = s !== "idea";
    $("wb-ent-questions").hidden = s !== "questions";
    $("wb-ent-ideas").hidden = s !== "ideas";
    const form = s === "form" || s === "preview";
    $("wb-ent-columns").hidden = !form;
    $("wb-ent-columns").dataset.show = s;
    $("wb-ent-bar").hidden = !form;
    if (editor) editor.close();
    if (form) schedulePreview(0);
    if (s === "ideas" && ideas) { ideas.draw(); ideas.refresh(); }
  }
  function go(step) { queue.setStep(step); showStep(step); }
  function previewShown() {
    return draft && queue && !$("wb-ent-columns").hidden && (wide() || $("wb-ent-columns").dataset.show === "preview") && $("wb-ent").offsetParent !== null;
  }
  function schedulePreview(ms) {
    clearTimeout(previewTimer);
    previewTimer = setTimeout(drawPreview, ms == null ? 600 : ms);
  }
  async function drawPreview() {
    if (!previewShown()) return;
    const did = draft.id, mine = ++previewSeq;
    await queue.flush();
    const r = await call("POST", "/entity-drafts/" + did + "/preview", { as_player: $("wb-ent-as-player").checked });
    if (mine !== previewSeq || !draft || draft.id !== did) return;
    const box = $("wb-ent-pv");
    if (r.ok) box.innerHTML = r.data.html; // the server's entity renderer
    else box.textContent = t(r.data.detail || "The preview could not be made");
  }

  // ── create, undo ──
  function ask(message, buttons) {
    const box = $("wb-ent-ask");
    const row = el("div", "wb-ent-actions");
    row.append(...buttons, btn("Cancel", () => { box.hidden = true; }));
    box.replaceChildren(own(el("p", "", message)), row);
    box.hidden = false;
    if (box.scrollIntoView) box.scrollIntoView({ block: "nearest" });
  }
  function jumpTo(field) {
    go("form");
    const target = $(field === "kind" ? "wb-ent-kind" : "wb-ent-name");
    target.focus();
    target.scrollIntoView({ block: "center" });
  }
  async function create(allowDuplicate) {
    if (!queue) return;
    if (editing()) { editor.review(); return; }
    const need = E().missing(queue.values());
    $("wb-ent-ask").hidden = true;
    if (need.length) { jumpTo(need[0]); return; }
    const button = $("wb-ent-create");
    button.disabled = true;
    const did = draft.id;
    try {
      if (!(await queue.flush()) || Object.keys(queue.errors()).length) {
        ask(t(Object.keys(queue.conflicts()).length ? "Choose between your text and the other device's first." : "The draft is not saved yet. Try again in a moment."), []);
        return;
      }
      const body = { revs: queue.revs() };
      if (allowDuplicate) body.allow_duplicate = true;
      const r = await call("POST", "/entity-drafts/" + did + "/create", body);
      if (!draft || draft.id !== did) return;
      if (r.ok) { await openDraft(did); return; }
      if (r.data.duplicate && r.data.duplicate.id) {
        const a = el("a", "new-chat-btn", t("Open it"));
        a.href = "/entity/" + r.data.duplicate.id; a.target = "_blank"; a.rel = "noopener";
        const dup = r.data.duplicate;
        ask(t("There is already a {name}.", { name: dup.name }), [a, btn("Put this into it instead", () => { $("wb-ent-ask").hidden = true; ideas.putInto({ id: dup.id, name: dup.name, kind: dup.kind }); }), btn("Create anyway", () => create(true))]);
      } else if (r.data.changed) {
        await openDraft(did);
        ask(t("The draft was changed on another device. Check it and press Create again."), []);
      } else {
        ask(t(r.data.detail || "The entity could not be saved"), []);
      }
    } finally { button.disabled = false; }
  }
  function drawDone(d) {
    const name = d.entity ? d.entity.name : "";
    const shown = d.fields.visible && d.fields.visible.v === true;
    const text = $("wb-ent-done-text");
    own(text).textContent = d.entity ? t("Created {name}.", { name }) + " " + t(shown ? "Visible to players." : "Hidden from players.") : t("The entity made here has been deleted.");
    $("wb-ent-open").hidden = !d.entity;
    if (d.entity) $("wb-ent-open").href = d.entity.url;
    $("wb-ent-undo").hidden = !d.entity;
  }
  async function undo() {
    if (!draft || !draft.change_id) return;
    const did = draft.id;
    const r = await call("POST", "/changes/" + draft.change_id + "/undo", {});
    if (!draft || draft.id !== did) return;
    if (!r.ok) { $("wb-ent-done-text").textContent = t(r.data.detail || "Could not undo"); return; }
    await openDraft(did);
    if (typeof root.loadProjectChanges === "function") root.loadProjectChanges(pid);
  }

  // a gap's button: the field in the form, with its ✨ sheet when the AI can help
  function openField(field, help) {
    go("form");
    if (help) ai.openSheet(field);
    const box = Array.from($("wb-ent-form").querySelectorAll(".wb-ent-field, .wb-ent-tfield")).find((n) => n.dataset.field === field);
    if (!box) return;
    const input = box.querySelector(field === "relations" ? "#wb-ent-search" : "input, textarea, select");
    if (input) input.focus();
    box.scrollIntoView({ block: "center" });
  }

  async function newDraft(opts) {
    await ready;
    const r = await call("POST", "/entity-drafts", opts && opts.idea ? { idea: String(opts.idea).slice(0, 4000) } : {});
    if (!r.ok) { showStart(); $("wb-ent-start-msg").textContent = t(r.data.detail || "Could not start a draft"); return; }
    ++opening;
    leave();
    show(r.data.draft);
  }

  function wire() {
    if (wired) return;
    wired = true;
    ai = root.wbEntAi({ $, t, el, btn, own, call, adopt, go, draft: () => draft, queue: () => queue, world: () => world, pid: () => pid, drawTemplate, drawQuestions: () => questions.draw(), drawIdeas: () => ideas.draw() });
    editor = root.wbEntEdit({ $, t, el, btn, own, call, adopt, go, openDraft, showStep, jumpTo, draft: () => draft, queue: () => queue, world: () => world, pid: () => pid, ai });
    ideas = root.wbEntIdeas({ $, t, el, btn, own, call, adopt, go, openField, draft: () => draft, queue: () => queue, world: () => world, pid: () => pid, template: templateNow, ai });
    focus = root.wbEntFocus({ $, t, el, btn, own, call, draft: () => draft, pid: () => pid });
    questions = root.wbEntAsk({ $, t, el, btn, own, call, adopt, go, draft: () => draft, queue: () => queue, pid: () => pid, ai, answered: () => { if (editing()) { go("idea"); return; } ideas.suggestOnce(); go("ideas"); } });
    $("wb-ent-new").onclick = () => newDraft();
    $("wb-ent-another").onclick = () => newDraft();
    $("wb-ent-back").onclick = () => { remember(0); showStart(); };
    $("wb-ent-undo").onclick = undo;
    $("wb-ent-create").onclick = () => create(false);
    $("wb-ent").querySelectorAll("[data-ent-step]").forEach((b) => { b.onclick = () => go(b.dataset.entStep); });
    $("wb-ent-by-hand").onclick = () => { go("form"); $("wb-ent-name").focus(); };
    Object.keys(PLAIN).forEach((k) => { $(PLAIN[k]).addEventListener("input", (e) => { if (queue) queue.set(k, e.target.value); }); });
    $("wb-ent-idea-box").addEventListener("input", (e) => { if (queue) queue.setIdea(e.target.value); });
    const kindChanged = (e) => {
      if (!queue) return;
      queue.set("kind", e.target.value);
      const kind = kindOf(e.target.value), sub = String(queue.value("subtype") || "");
      if (sub && kind && kind.subtypes.length && !kind.subtypes.some((s) => s.toLowerCase() === sub.toLowerCase())) queue.set("subtype", "");
      drawKinds(); drawSubtype(); drawTemplate(); ai.draw(true);
    };
    $("wb-ent-kind").onchange = kindChanged;
    $("wb-ent-idea-kind").onchange = kindChanged;
    $("wb-ent-template").onchange = (e) => { if (queue) { queue.set("template_id", Number(e.target.value)); drawTemplate(); ai.draw(true); } };
    $("wb-ent-visible").onchange = (e) => { if (queue) queue.set("visible", e.target.checked); };
    $("wb-ent-as-player").onchange = () => schedulePreview(0);
    $("wb-ent-search").addEventListener("input", () => { clearTimeout(searchTimer); searchTimer = setTimeout(search, 250); });
    $("wb-ent-restore-yes").onclick = () => {
      if (!queue || !queue.offer) return;
      const back = queue.offer;
      queue.offer = null;
      $("wb-ent-restore").hidden = true;
      Object.keys(back.set).forEach((k) => queue.set(k, back.set[k]));
      if (back.idea != null) queue.setIdea(back.idea);
      fill();
    };
    $("wb-ent-restore-no").onclick = () => { if (!queue) return; queue.offer = null; $("wb-ent-restore").hidden = true; persist(queue, copyKey()); };
    // leaving a field saves at once; so does leaving the page
    $("wb-ent").addEventListener("focusout", (e) => { if (queue && e.target.matches("input, textarea, select")) queue.flush(); });
    document.addEventListener("visibilitychange", () => { if (document.hidden) { if (queue) queue.flush(); } else refresh(); });
    if (root.matchMedia) root.matchMedia("(min-width: 901px)").addEventListener("change", () => schedulePreview(0));
    if (root.ndDictation) root.ndDictation.attach($("wb-ent-idea-box"), $("wb-ent-mic"), { onError: (m) => { $("wb-ent-saved").textContent = m; } });
  }

  // the tab came back: another device or another tab of this page may have changed things
  async function refresh() {
    if (!pid || $("wb-ent").offsetParent === null) return;
    if (!draft) { loadList(); return; }
    const did = draft.id;
    const r = await call("GET", "/entity-drafts/" + did);
    if (!draft || draft.id !== did) return;
    if (r.status === 404) { remember(0); showStart(); return; }
    if (!r.ok) return;
    const fresh = r.data.draft;
    if (fresh.status !== draft.status) { show(fresh); return; }
    if (fresh.status === "created") { draft = fresh; drawDone(fresh); return; }
    adopt(fresh);
    schedulePreview(0);
  }

  // a project was chosen: its drafts, and the one that was open when the page was last here
  function load(id) {
    wire();
    if (root.wbThin) root.wbThin.load(id);
    if (root.wbEntNotes) root.wbEntNotes.load(id);
    if (id === pid) { ready = ready.then(refresh); return ready; }
    leave();
    pid = id;
    const mine = ++opening;
    $("wb-ent-editor").hidden = true;
    $("wb-ent-start").hidden = false;
    ready = loadList().then(async (data) => {
      const did = remembered();
      if (!data || !did || mine !== opening) return;
      if ((data.drafts || []).some((d) => d.id === did) || (data.made || []).some((d) => d.id === did)) await openDraft(did);
      else remember(0);
    });
    return ready;
  }

  root.wbEntities = { load, newDraft, shown: () => { ready = ready.then(refresh); return ready; } };
})(typeof window !== "undefined" ? window : globalThis);
