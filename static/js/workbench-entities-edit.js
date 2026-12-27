"use strict";
// The Entities tab on an entity that exists (docs/ENTITIES_TAB_PLAN.md, pass 5): picking it, what the form says while editing, "changed elsewhere", the review
// (current and resulting text of every field, with what a replacement would drop), Save and Undo. The server composes and checks every text; this file only
// shows it and sends the GM's ticks. Everything from the world or the model goes into the page as text.
(function (root) {
  if (typeof document === "undefined") return;
  const MODES = { replace: "Replace", after: "Add after", before: "Add before", section: "Add as a section", add: "Add" };

  root.wbEntEdit = function (ui) {
    const { $, t, el, btn, own, call } = ui;
    let pickSeq = 0, pickTimer = null, reviewSeq = 0;
    // the review on screen: the server's answer, the ticks and the chosen modes
    let shown = null, picked = {}, reveal = {}, modes = {}, message = "", busy = false;
    const editing = () => !!(ui.draft() && ui.draft().target_id);
    const edit = () => (ui.draft() && ui.draft().edit) || {};
    const path = (rest) => "/entity-drafts/" + ui.draft().id + rest;
    const kindText = (id) => { const k = ui.world().kinds.find((x) => x.id === id); return k ? k.icon + " " + t(k.label) : id || ""; };

    // ── picking ──
    async function search() {
      const mine = ++pickSeq;
      const box = $("wb-ent-pick-found");
      const r = await call("GET", "/put/entities?q=" + encodeURIComponent($("wb-ent-pick-search").value.trim()));
      if (mine !== pickSeq) return;
      if (!r.ok) { box.replaceChildren(el("p", "wb-sub", t(r.data.detail || "Could not search"))); return; }
      const found = r.data.entities || [];
      box.replaceChildren(...found.map((e) => {
        const b = btn("", () => choose(e.id));
        b.dataset.entity = e.id;
        own(b).textContent = kindText(e.kind) + " · " + e.name;
        return b;
      }));
      if (!found.length) box.appendChild(el("p", "wb-sub", t("No entity found.")));
    }
    async function choose(id) {
      const r = await call("POST", "/entity-drafts/edit", { entity_id: id });
      if (!r.ok) { $("wb-ent-start-msg").textContent = t(r.data.detail || "Could not open the entity"); return; }
      closePicker();
      await ui.openDraft(r.data.draft.id);
    }
    function closePicker() {
      $("wb-ent-pick").hidden = true;
      $("wb-ent-edit").setAttribute("aria-expanded", "false");
      $("wb-ent-pick-search").value = "";
      $("wb-ent-pick-found").replaceChildren();
    }
    $("wb-ent-edit").onclick = () => {
      if (!$("wb-ent-pick").hidden) { closePicker(); return; }
      $("wb-ent-pick").hidden = false;
      $("wb-ent-edit").setAttribute("aria-expanded", "true");
      $("wb-ent-pick-search").focus();
      search();
    };
    $("wb-ent-pick-search").addEventListener("input", () => { clearTimeout(pickTimer); pickTimer = setTimeout(search, 250); });

    // ── the form while editing ──
    function draw() {
      if (!ui.draft()) return;
      const on = editing(), e = edit(), entity = e.entity || {};
      $("wb-ent-editing").hidden = !on;
      $("wb-ent-editing-text").textContent = !on ? "" : entity.gone ? t("The entity of this draft no longer exists.") : t("Editing {name}. Nothing changes on it until you save.", { name: entity.name });
      $("wb-ent-editing-open").hidden = !on || !!entity.gone;
      if (entity.url) $("wb-ent-editing-open").href = entity.url;
      const saved = on && e.saved;
      $("wb-ent-savedbox").hidden = !saved;
      $("wb-ent-savedbox-text").textContent = saved ? t("Saved to {name}.", { name: entity.name }) + " " + new Date(saved.at * 1000).toLocaleString() : "";
      $("wb-ent-idea-label").textContent = t(on ? "What do you want to change?" : "What do you want to make? A few words are enough.");
      $("wb-ent-write").textContent = t(on ? "Rewrite the description" : "Write it now");
      $("wb-ent-by-hand").textContent = t(on ? "Change it by hand" : "Fill in by hand");
      $("wb-ent-idea-kind-box").hidden = on;
      $("wb-ent-fixed").hidden = !on;
      ["wb-ent-kind", "wb-ent-template", "wb-ent-visible"].forEach((id) => { $(id).disabled = on; });
      $("wb-ent-create").textContent = t(on ? "Review changes" : "Create");
      const have = $("wb-ent-have");
      const links = on ? e.relations || [] : [];
      have.hidden = !links.length;
      have.replaceChildren(...links.map((r) => {
        const li = el("li", "");
        const a = own(el("a", "wb-ent-relname", r.to));
        a.href = "/entity/" + r.to_id; a.target = "_blank"; a.rel = "noopener";
        if (r.out) li.append(own(el("span", "", (r.type || "related to") + " ")), a);
        else li.append(a, own(el("span", "", " " + (r.type || "related to"))), el("span", "", " " + t("(points here)")));
        return li;
      }));
      const which = $("wb-ent-gm-which");
      which.hidden = !on || !(e.html_note || e.notes > 1);
      which.textContent = e.html_note ? t("The newest note is formatted text. What you write here is added as a new note.") : e.notes > 1 ? t("This is the newest GM note. The other notes stay as they are.") : "";
    }
    // under each field that changed on the entity since the draft read it
    function issues() {
      if (!editing()) return;
      Object.keys(edit().changed || {}).forEach((key) => {
        const box = key.startsWith("tf:")
          ? Array.from($("wb-ent-form").querySelectorAll(".wb-ent-tfield")).find((n) => n.dataset.field === key)
          : $("wb-ent-form").querySelector('.wb-ent-field[data-field="' + key + '"]');
        if (box) box.appendChild(elsewhere(key, edit().changed[key]));
      });
    }
    function elsewhere(key, theirs) {
      const note = el("div", "wb-ent-issue wb-ent-elsewhere");
      note.append(el("span", "", t("The entity was changed elsewhere. It now says:")), own(el("blockquote", "", String(theirs).slice(0, 600))),
        btn("Keep my text", () => rebase(key, "mine")), btn("Take theirs", () => rebase(key, "theirs")));
      return note;
    }
    async function rebase(field, keep) {
      const d = ui.draft();
      if (!(await ui.queue().flush())) return;
      const r = await call("POST", path("/rebase"), { field, keep });
      if (ui.draft() !== d) return;
      if (r.ok) { ui.adopt(r.data.draft); if (!$("wb-ent-review").hidden) await load(); }
      else await ui.openDraft(d.id);
    }
    function bar() {
      const e = edit(), n = (e.pending || []).length;
      const unsaved = ui.queue() && ui.queue().unsaved();
      const line = unsaved ? t("Saving…") : n ? t("Fields that differ from the entity: {n}.", { n }) : t("Nothing differs from the entity yet.");
      $("wb-ent-create").textContent = t("Review changes");
      if ($("wb-ent-line").textContent !== line) $("wb-ent-line").textContent = line;
    }

    // ── the review ──
    function close() {
      if ($("wb-ent-review").hidden) return;
      reviewSeq += 1;
      $("wb-ent-review").hidden = true;
      $("wb-ent-review").replaceChildren();
      shown = null;
    }
    async function review() {
      $("wb-ent-ask").hidden = true;
      picked = {}; reveal = {}; modes = {}; message = ""; shown = null;
      if (!(await ui.queue().flush()) || Object.keys(ui.queue().errors()).length) {
        $("wb-ent-line").textContent = t("The draft is not saved yet. Try again in a moment.");
        return;
      }
      $("wb-ent-columns").hidden = true;
      $("wb-ent-bar").hidden = true;
      $("wb-ent-review").hidden = false;
      await load();
      if ($("wb-ent-review").scrollIntoView) $("wb-ent-review").scrollIntoView({ block: "start" });
    }
    async function load() {
      const d = ui.draft(), mine = ++reviewSeq;
      const r = await call("POST", path("/review"), { modes });
      if (mine !== reviewSeq || ui.draft() !== d) return;
      if (!r.ok) { message = r.data.detail || "Could not make the review"; shown = { items: [], emptied: [] }; } else take(r.data);
      drawReview();
    }
    // a fresh review: a field keeps its tick only while what would be written is what was ticked
    function take(data) {
      const before = {};
      ((shown && shown.items) || []).forEach((i) => { before[i.key] = i.hash; });
      shown = data;
      data.items.forEach((i) => {
        if (before[i.key] === i.hash) return;
        picked[i.key] = root.wbEnt.startsPicked(i);
        reveal[i.key] = false;
      });
    }
    function textBlock(title, text, cls) {
      const box = el("div", "wb-ent-side " + cls);
      box.appendChild(el("span", "wb-sub", t(title)));
      box.appendChild(text ? own(el("blockquote", "", text)) : el("p", "wb-sub", t("(empty)")));
      return box;
    }
    function itemBox(i) {
      const box = el("section", "wb-ent-card wb-ent-change");
      box.dataset.key = i.key;
      const head = el("label", "wb-ent-check");
      const tick = el("input");
      tick.type = "checkbox"; tick.className = "wb-ent-tick";
      tick.disabled = !root.wbEnt.savable(i);
      tick.checked = !!picked[i.key] && !tick.disabled;
      tick.onchange = () => { picked[i.key] = tick.checked; drawSaveButton(); };
      const name = el("strong", "", i.key.startsWith("tf:") ? i.label : t(i.label));
      if (i.key.startsWith("tf:")) own(name);
      head.append(tick, name);
      box.appendChild(head);
      if (i.modes.length > 1) {
        const select = el("select", "wb-input wb-ent-mode");
        select.setAttribute("aria-label", t("How to put it in"));
        i.modes.forEach((m) => { const o = el("option", "", t(i.key === "gm_note" && m === "after" ? "Add as a new note" : MODES[m])); o.value = m; select.appendChild(o); });
        select.value = i.mode;
        select.onchange = () => { modes[i.key] = select.value; load(); };
        box.appendChild(select);
      }
      const sides = el("div", "wb-ent-sides");
      if (i.key === "relations") sides.append(textBlock("Connected now", i.current, "wb-ent-now"), textBlock("Added by saving", i.proposed, "wb-ent-after"));
      else if (i.key === "gm_note" && i.mode === "after") sides.append(textBlock("Newest note now", i.current, "wb-ent-now"), textBlock("New note", i.result, "wb-ent-after"));
      else sides.append(textBlock("Now", i.current, "wb-ent-now"), textBlock("After saving", i.result, "wb-ent-after"));
      box.appendChild(sides);
      (i.warnings || []).forEach((w) => {
        const line = root.wbEnt.warningLine(w);
        box.appendChild(own(el("p", "wb-ent-note", "⚠ " + t(line.text, line.vars))));
      });
      if (i.blocked) box.appendChild(el("p", "wb-ent-note", "⚠ " + t(i.blocked)));
      if (i.conflict) box.appendChild(elsewhere(i.key, i.current));
      if (i.leak) {
        const lab = el("label", "wb-ent-check");
        const ok = el("input");
        ok.type = "checkbox"; ok.className = "wb-ent-reveal"; ok.checked = !!reveal[i.key];
        ok.onchange = () => { reveal[i.key] = ok.checked; drawSaveButton(); };
        lab.append(ok, el("span", "", t("Save it anyway: players will be able to read it")));
        box.appendChild(lab);
      }
      return box;
    }
    function chosen() { return root.wbEnt.savePayload((shown || {}).items, picked, reveal); }
    function drawSaveButton() {
      const b = $("wb-ent-review").querySelector("#wb-ent-apply");
      if (!b) return;
      const body = chosen();
      const blocked = shown.items.some((i) => i.leak && body.fields[i.key] && !reveal[i.key]);
      b.disabled = busy || blocked || !Object.keys(body.fields).length;
    }
    function drawReview() {
      const box = $("wb-ent-review");
      const entity = shown.entity || (edit().entity || {});
      box.replaceChildren(el("h3", "", t("Review changes")));
      if (message) box.appendChild(el("p", "wb-ent-note", t(message)));
      if (!shown.items.length) box.appendChild(el("p", "wb-sub", t("Nothing differs from the entity yet.")));
      else box.appendChild(el("p", "wb-sub", t("Only the ticked fields are saved. A change that would drop or reveal something starts unticked.")));
      shown.items.forEach((i) => box.appendChild(itemBox(i)));
      if ((shown.emptied || []).length) box.appendChild(el("p", "wb-sub", t("Emptied fields are not saved. Clear them on the entity page.")));
      const row = el("div", "wb-ent-actions");
      if (shown.items.length) {
        const save = btn("", apply, "save-chat-btn wb-ent-primary");
        save.id = "wb-ent-apply";
        save.textContent = t("Save to {name}", { name: entity.name || "" });
        own(save);
        row.appendChild(save);
      }
      row.appendChild(btn("Back to the form", () => ui.go("form")));
      box.appendChild(row);
      drawSaveButton();
    }
    // Drafts & Changes lists what was just saved or undone
    const changesMoved = () => { if (typeof root.loadProjectChanges === "function") root.loadProjectChanges(ui.pid()); };
    async function apply() {
      const d = ui.draft(), body = chosen();
      // one id per click: a repeated request writes nothing twice
      body.op = "save-" + Date.now().toString(36) + "-" + Math.random().toString(36).slice(2, 8);
      busy = true;
      drawSaveButton();
      const r = await call("POST", path("/apply"), body);
      busy = false;
      if (ui.draft() !== d) return;
      if (r.ok) { changesMoved(); await ui.openDraft(d.id); return; }
      message = r.data.detail || "Nothing was saved: the entity was not changed";
      if (r.data.review) { take(r.data.review); drawReview(); } else await load();
    }
    async function unsave() {
      const d = ui.draft();
      $("wb-ent-unsave").disabled = true;
      try {
        const r = await call("POST", path("/unsave"), {});
        if (ui.draft() !== d) return;
        if (r.ok) { changesMoved(); await ui.openDraft(d.id); return; }
        $("wb-ent-savedbox-text").textContent = t(r.data.detail || "Could not undo");
      } finally { $("wb-ent-unsave").disabled = false; }
    }
    $("wb-ent-unsave").onclick = unsave;

    return {
      draw, issues, bar, review, close,
      open() { close(); },
      leave() { close(); clearTimeout(pickTimer); closePicker(); },
    };
  };
})(typeof window !== "undefined" ? window : globalThis);
