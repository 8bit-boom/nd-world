"use strict";
// The Entities tab's "Ideas for it" step (docs/ENTITIES_TAB_PLAN.md, 2.3): one card each for the kind, names, what the world already has, connections, hooks,
// gaps and contradictions. What the world alone can tell is there with no AI. Nothing is applied by itself: a button asks the server, which takes the value from
// the draft, never from this page. "Put this into it instead" is the Workbench's own Put sheet (workbench-put-ui.js). All words are put in as text.
(function (root) {
  if (typeof document === "undefined") return;

  const CARDS = ["kind", "names", "dup", "links", "hooks", "gaps", "conflicts"];

  root.wbEntIdeas = function (ui) {
    const { $, t, el, btn, own, call, ai } = ui;
    const sigs = {};
    let message = "", putFor = 0, wanted = false;

    const d = () => ui.draft();
    const ideas = () => d().ideas || {};
    const value = (k) => String(ui.queue().value(k) == null ? "" : ui.queue().value(k));
    const kindName = (id) => { const k = ui.world().kinds.find((x) => x.id === id); return k ? k.icon + " " + t(k.label) : id; };

    // ── to the server ──
    async function act(body, field) {
      const q = ui.queue(), draft = d();
      message = "";
      if (!(await q.flush())) { message = t("The draft is not saved yet. Try again in a moment."); draw(); return; }
      if (field) body.rev = q.revs()[field] || 0;
      const r = await call("POST", "/entity-drafts/" + draft.id + "/idea", body);
      if (ui.queue() !== q) return;
      if (!r.ok) {
        message = t(r.data.detail || "Could not do that");
        const fresh = await call("GET", "/entity-drafts/" + draft.id);
        if (ui.queue() !== q) return;
        if (fresh.ok) ui.adopt(fresh.data.draft);
        draw();
        return;
      }
      ui.adopt(r.data.draft);
      draw();
    }
    // the draft as the server sees it now: what the world alone tells changes with the text
    async function refresh() {
      const q = ui.queue(), draft = d();
      if (!q || !draft) return;
      await q.flush();
      const r = await call("GET", "/entity-drafts/" + draft.id);
      if (ui.queue() !== q || !r.ok) return;
      ui.adopt(r.data.draft);
      draw();
      // asked for once, after the questions
      if (wanted) {
        wanted = false;
        // skipped questions on an empty draft leave nothing to work from
        const some = String(draft.idea || "").trim() || ["name", "summary", "body"].some((k) => value(k).trim()) || ((draft.ask || {}).status === "answered");
        if (some && ai.ready() && !ideas().made && !ai.running()) ai.start({ step: "ideas" });
      }
    }

    // ── "Put this into it instead" ──
    function sources() {
      const q = ui.queue(), out = [];
      const add = (label, text, target, mode, only) => { if (String(text || "").trim()) out.push({ label, text: String(text), target, mode, only }); };
      add(t("Description"), q.value("body"), "description", "after");
      add(t("Summary"), q.value("summary"), "summary", "fill");
      add(t("Tags"), q.value("tags"), "tags", "after");
      add(t("Other names"), q.value("aliases"), "aliases", "after");
      add(t("Name, as another name"), q.value("name"), "aliases", "after");
      // a GM note goes into a GM note and nowhere else
      add(t("GM note"), q.value("gm_note"), "gm_note", "after", ["gm_note"]);
      const values = q.value("fields") || {};
      const tpl = ui.template();
      (tpl ? tpl.fields : []).forEach((f) => add(f.label, values[f.id], "field:" + f.id, "fill"));
      return out;
    }
    const putContext = () => ({
      api: (path) => "/api/ai/projects/" + ui.pid() + path,
      json: async (method, url, body) => {
        try {
          const r = await fetch(url, { method, credentials: "same-origin", headers: body ? { "Content-Type": "application/json" } : {}, body: body ? JSON.stringify(body) : undefined });
          return { ok: r.ok, status: r.status, data: await r.json().catch(() => ({})) };
        } catch (e) { return { ok: false, status: 0, data: {} }; }
      },
      writePolicy: () => { const e = $("project-write-policy-input"); return e ? e.value : "propose_only"; },
      openChanges: () => { if (typeof root.showProjectWorkbenchPanel === "function") root.showProjectWorkbenchPanel("changes"); if (typeof root.loadProjectChanges === "function") root.loadProjectChanges(ui.pid()); },
      refreshChanges: () => { if (typeof root.loadProjectChanges === "function") root.loadProjectChanges(ui.pid()); },
    });
    function putSheet(entity) {
      putFor = entity.id;
      const host = $("wb-ent-put");
      host.replaceChildren();
      const list = sources();
      if (!list.length) { host.appendChild(el("p", "wb-sub", t("This draft has no text to put there yet."))); return; }
      const box = el("div", "wb-ent-card wb-ent-putbox");
      const label = el("label", "", t("What to put"));
      const select = el("select", "wb-input");
      select.id = "wb-ent-put-what";
      label.htmlFor = select.id;
      list.forEach((s, i) => { const o = el("option", "", s.label); o.value = String(i); select.appendChild(o); });
      const flow = el("div");
      const open = () => {
        const s = list[Number(select.value)];
        flow.replaceChildren();
        root.wbPutUi.flow(flow, { ctx: putContext(), entity, text: s.text, target: s.target, mode: s.mode, only: s.only });
      };
      select.onchange = open;
      box.append(label, select, flow, el("p", "wb-sub", t("The draft stays until you delete it.")), btn("Close", () => { putFor = 0; host.replaceChildren(); }));
      host.appendChild(box);
      open();
      if (box.scrollIntoView) box.scrollIntoView({ block: "nearest" });
    }

    // ── the cards ──
    function card(name, title, sig, fill) {
      const host = $("wb-ent-card-" + name);
      const s = JSON.stringify(sig);
      if (sigs[name] === s) return;
      sigs[name] = s;
      host.replaceChildren();
      if (sig === null) return;
      const box = el("section", "wb-ent-card");
      box.appendChild(el("h3", "", t(title)));
      fill(box);
      host.appendChild(box);
    }
    const row = (...kids) => { const r = el("div", "wb-ent-actions"); r.append(...kids); return r; };
    const openLink = (href, label) => { const a = el("a", "new-chat-btn", t(label)); a.href = href; a.target = "_blank"; a.rel = "noopener"; return a; };

    function drawKind() {
      const s = ideas().kind;
      const show = !!s && (s.kind !== value("kind") || (!!s.subtype && s.subtype.toLowerCase() !== value("subtype").toLowerCase()));
      card("kind", "Kind", show ? [s, value("kind")] : null, (box) => {
        box.appendChild(own(el("p", "wb-ent-pick", kindName(s.kind) + (s.subtype ? " · " + s.subtype : ""))));
        if (s.why) box.appendChild(s.by === "words" ? el("p", "wb-sub", t(s.why)) : own(el("p", "wb-sub", s.why)));
        box.appendChild(row(btn("Use", () => act({ action: "kind" }, "kind"))));
      });
    }
    function drawNames() {
      const names = (ideas().names || []).filter((n) => n.name.toLowerCase() !== value("name").toLowerCase());
      const on = ai.ready(), busy = ai.running();
      card("names", "Names", names.length || on ? [names, on, busy, !!value("name")] : null, (box) => {
        const list = row(...names.map((n) => { const b = btn("", () => act({ action: "name", index: n.i }, "name"), "new-chat-btn wb-ent-namepick"); own(b).textContent = n.name; return b; }));
        box.appendChild(list);
        if (names.length && value("name")) box.appendChild(el("p", "wb-sub", t("Tapping a name replaces the one in the form; Undo there brings it back.")));
        if (!names.length) box.appendChild(el("p", "wb-sub", t("No names yet.")));
        if (on) { const more = btn("More names", () => ai.start({ step: "ideas", how: "names" })); more.disabled = busy; box.appendChild(row(more)); }
      });
    }
    function drawDuplicates() {
      const aside = ideas().dismissed_duplicates || [];
      const all = ((d().checks || {}).duplicates) || [];
      const there = all.filter((x) => x.id && !aside.includes(x.id)).slice(0, 4);
      const waiting = all.filter((x) => x.change_id).slice(0, 3);
      card("dup", "Already in the world?", there.length || waiting.length ? [there, waiting] : null, (box) => {
        there.forEach((e) => {
          const item = el("div", "wb-ent-dup");
          item.appendChild(own(el("p", "wb-ent-pick", e.name + " · " + kindName(e.kind))));
          const put = btn("Put this into it instead", () => putSheet({ id: e.id, name: e.name, kind: e.kind }), "new-chat-btn wb-ent-putinto");
          // an entity being edited is not poured into another one from here
          item.appendChild(row(openLink("/entity/" + e.id, "Open it"), ...(d().target_id ? [] : [put]), btn("It is a different one", () => { if (putFor === e.id) { putFor = 0; $("wb-ent-put").replaceChildren(); } act({ action: "dismiss", to: "duplicate", to_id: e.id }); })));
          box.appendChild(item);
        });
        waiting.forEach((e) => box.appendChild(own(el("p", "wb-sub", t("Waiting in Drafts & Changes: {name}", { name: e.name })))));
      });
    }
    function drawLinks() {
      const have = new Set((ui.queue().value("relations") || []).map((x) => x.to_id));
      const links = (ideas().links || []).filter((l) => !have.has(l.to_id));
      card("links", "Connections", links.length ? links : null, (box) => {
        links.forEach((l) => {
          const item = el("div", "wb-ent-option");
          const head = el("p", "wb-ent-pick");
          const a = own(el("a", "wb-ent-relname", l.to));
          a.href = "/entity/" + l.to_id; a.target = "_blank"; a.rel = "noopener";
          head.append(own(el("span", "", (l.type || "related to") + " ")), a);
          item.appendChild(head);
          if (l.why) item.appendChild(own(el("p", "wb-sub", l.why)));
          item.appendChild(row(btn("Add", () => act({ action: "link", to_id: l.to_id }, "relations"))));
          box.appendChild(item);
        });
      });
    }
    function drawHooks() {
      const hooks = ideas().hooks || [];
      card("hooks", "Hooks", hooks.length ? hooks : null, (box) => {
        box.appendChild(el("p", "wb-sub", t("Players can read the description. The GM note is only yours.")));
        hooks.forEach((h) => {
          const item = el("div", "wb-ent-option");
          item.appendChild(own(el("blockquote", "", h.text)));
          if (h.private) item.appendChild(el("p", "wb-sub", t("Names something players cannot see: GM note only.")));
          const buttons = h.private ? [] : [btn("Add to description", () => act({ action: "hook", index: h.i, to: "body" }, "body"))];
          buttons.push(btn("Add to GM note", () => act({ action: "hook", index: h.i, to: "gm_note" }, "gm_note")));
          item.appendChild(row(...buttons));
          box.appendChild(item);
        });
      });
    }
    const GAPS = { summary: "No summary yet.", body: "The description is short.", tags: "No tags yet.", relations: "Nothing is connected to it.", fields: "Some fields of the template are empty." };
    function emptyField() {
      const tpl = ui.template(), values = ui.queue().value("fields") || {};
      const f = tpl && tpl.fields.find((x) => x.type !== "list" && !String(values[x.id] == null ? "" : values[x.id]).trim());
      return f ? "tf:" + f.id : "";
    }
    function drawGaps() {
      const gaps = ((d().checks || {}).gaps) || [];
      const on = ai.ready();
      card("gaps", "Gaps", gaps.length ? [gaps, on] : null, (box) => {
        gaps.forEach((g) => {
          const item = el("div", "wb-ent-gap");
          item.appendChild(el("span", "", t(GAPS[g] || g)));
          const field = g === "fields" ? emptyField() : g;
          const help = on && g !== "relations" && field;
          item.appendChild(btn(help ? "Fill with AI" : "Go to the field", () => ui.openField(field || "fields", !!help), "new-chat-btn wb-ent-gapfill"));
          box.appendChild(item);
        });
      });
    }
    function drawConflicts() {
      const found = ideas().conflicts || [], check = ideas().check, on = ai.ready(), busy = ai.running();
      card("conflicts", "Contradictions", found.length || check || on ? [found, check, on, busy] : null, (box) => {
        found.forEach((c) => {
          const item = el("div", "wb-ent-option");
          item.appendChild(own(el("p", "wb-ent-pick", c.claim)));
          item.appendChild(own(el("blockquote", "", "“" + c.quote + "” — " + c.title)));
          const buttons = c.url ? [openLink(c.url, "Open source")] : [];
          buttons.push(btn("Dismiss", () => act({ action: "dismiss", to: "conflict", index: c.i })));
          item.appendChild(row(...buttons));
          box.appendChild(item);
        });
        if (check) {
          if (check.note) box.appendChild(el("p", "wb-sub", t(check.note)));
          else if (!found.length) box.appendChild(el("p", "wb-sub", t("No contradiction found in {n} passages.", { n: check.passages })));
          if (check.stale) box.appendChild(el("p", "wb-ent-note", t("The text changed since this check.")));
        }
        if (on) { const go = btn("Check against the sources", () => ai.start({ step: "check" })); go.disabled = busy; box.appendChild(row(go)); }
      });
    }

    function drawButtons() {
      const on = ai.ready(), busy = ai.running(), made = !!ideas().made;
      const sig = JSON.stringify([d().id, on, busy, made]);
      if (sigs.buttons === sig) return;
      sigs.buttons = sig;
      const list = [];
      if (on) {
        const write = btn("Write the draft", () => { ui.go("form"); ai.start({ step: "write" }); }, "save-chat-btn wb-ent-primary wb-ent-ideas-write");
        // suggestions still on their way do not hold the writing up
        write.disabled = ai.busy();
        const suggest = btn(made ? "Think again" : "Suggest ideas", () => ai.start({ step: "ideas" }), "new-chat-btn wb-ent-suggest");
        suggest.disabled = busy;
        list.push(write, suggest);
      }
      list.push(btn("Go to the form", () => ui.go("form")));
      $("wb-ent-ideas-buttons").replaceChildren(...list);
    }

    function draw() {
      if (!d() || !ui.queue() || $("wb-ent-ideas").hidden) return;
      $("wb-ent-ideas-off").hidden = ai.ready();
      const line = $("wb-ent-ideas-msg");
      if (line.textContent !== message) line.textContent = message;
      line.hidden = !message;
      drawKind(); drawNames(); drawDuplicates(); drawLinks(); drawHooks(); drawGaps(); drawConflicts(); drawButtons();
    }

    return {
      draw,
      refresh,
      // after the questions: the ideas are asked for once, if there is an AI
      suggestOnce() { wanted = true; },
      putInto(entity) { ui.go("ideas"); putSheet(entity); },
      open() {
        Object.keys(sigs).forEach((k) => delete sigs[k]);
        message = ""; putFor = 0; wanted = false;
        CARDS.forEach((c) => $("wb-ent-card-" + c).replaceChildren());
        $("wb-ent-put").replaceChildren();
      },
    };
  };
})(typeof window !== "undefined" ? window : globalThis);
