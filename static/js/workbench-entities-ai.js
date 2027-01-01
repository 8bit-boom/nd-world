"use strict";
// The Entities tab's AI (docs/ENTITIES_TAB_PLAN.md, pass 2): "Write it now", the line that follows a step (with Stop and Try again), the ✨ help of each field,
// the suggestions under a field (Use / Add below / Dismiss / Undo), the AI mark and the tab's own settings. Steps run on the server: this file starts them, asks
// how they are doing and shows what came back. Everything the model or the GM wrote goes into the page as text.
(function (root) {
  if (typeof document === "undefined") return;

  const HOWS = [["suggest", "Suggest"], ["improve", "Improve"], ["shorter", "Shorter"], ["longer", "Longer"], ["fix", "Fix language"]];
  const HELPED = ["name", "subtype", "aliases", "summary", "body", "tags", "gm_note"];
  const POLL_MS = 1000;

  root.wbEntAi = function (ui) {
    const { $, t, el, btn, own, call } = ui;
    let timer = null, sheet = null /* the field whose ✨ sheet is open */, wish = "", local = null /* a refusal of the last start */, shown = "";

    const ready = () => !!(ui.world().ai && ui.world().ai.ready);
    const running = () => !!(ui.draft() && ui.draft().run && ui.draft().run.state === "running");
    // ideas and checks are optional: writing does not wait for them
    const busy = () => running() && !["ideas", "check"].includes(ui.draft().run.step);
    const keyOf = (field) => (field.startsWith("tf:") ? "fields" : field);
    const boxOf = (field) => Array.from($("wb-ent-form").querySelectorAll(".wb-ent-field, .wb-ent-tfield")).find((n) => n.dataset.field === field);
    const value = (field) => {
      const q = ui.queue();
      const v = field.startsWith("tf:") ? (q.value("fields") || {})[field.slice(3)] : q.value(field);
      return v == null ? "" : String(v);
    };
    const dismissedKey = () => "wb-ent-dismissed-" + ui.pid() + "-" + ui.draft().id;
    const dismissed = () => { try { return Number(localStorage.getItem(dismissedKey())) || 0; } catch (e) { return 0; } };
    const dismiss = () => {
      try { localStorage.setItem(dismissedKey(), String((ui.draft().run || {}).job_id || 0)); } catch (e) { /* private window */ }
      local = null;
      draw();
    };

    // ── steps ──
    async function start(body) {
      const q = ui.queue(), d = ui.draft();
      if (!q || !d) return;
      local = null;
      const saved = await q.flush();
      if (ui.queue() !== q) return;
      if (!saved) { local = t("The draft is not saved yet. Try again in a moment."); draw(); return; }
      const r = await call("POST", "/entity-drafts/" + d.id + "/run", body);
      if (ui.queue() !== q) return;
      if (!r.ok) { local = t(r.data.detail || "Could not start the step"); draw(); return; }
      sheet = null;
      ui.adopt(r.data.draft);
    }
    async function stop() {
      const d = ui.draft();
      const r = await call("POST", "/entity-drafts/" + d.id + "/stop", {});
      if (r.ok && ui.draft() === d) ui.adopt(r.data.draft);
    }
    function poll() {
      if (!running()) { clearTimeout(timer); timer = null; return; }
      if (timer) return; // typing redraws often: one question to the server at a time is enough
      const d = ui.draft();
      timer = setTimeout(async () => {
        timer = null;
        const r = await call("GET", "/entity-drafts/" + d.id);
        if (ui.draft() !== d) return;
        if (r.ok) ui.adopt(r.data.draft);
        else poll();
      }, POLL_MS);
    }
    const retry = () => {
      const run = ui.draft().run;
      start({ step: run.step, field: run.field || "", how: run.how || "", wish: run.wish || "", output_language: run.over || undefined });
    };

    function drawRun() {
      const box = $("wb-ent-run");
      const view = local ? { kind: "failed", text: local, buttons: ["close"] } : root.wbEnt.runView(ui.draft().run, dismissed());
      box.hidden = !view;
      box.dataset.kind = view ? view.kind : "";
      const set = (id, text) => { if ($(id).textContent !== text) $(id).textContent = text; };
      set("wb-ent-run-text", view && view.text ? t(view.text) : "");
      set("wb-ent-run-note", view && view.note ? t(view.note) : "");
      drawSwitch();
      set("wb-ent-run-time", view && view.kind === "running" ? t("{n} s", { n: view.seconds }) : "");
      const buttons = view ? view.buttons : [];
      const holder = $("wb-ent-run-buttons");
      if (holder.dataset.have === buttons.join()) return;
      holder.dataset.have = buttons.join();
      const make = {
        stop: () => btn("Stop", stop), skip: () => btn("Skip", () => call("POST", "/entity-drafts/" + ui.draft().id + "/skip-look", {})), retry: () => btn("Try again", retry), close: () => btn("Close", dismiss),
        without: () => btn("Continue without AI", () => { dismiss(); ui.go("form"); }),
        continue: () => btn("Continue writing", () => start({ step: "write", how: "continue" })),
      };
      holder.replaceChildren(...buttons.map((b) => make[b]()));
    }

    // the step was written in the entry's language, or in another than the entry's: one click writes it the other way
    function drawSwitch() {
      const run = ui.draft().run || {}, other = !local && run.state === "done" ? run.switch : null;
      let line = $("wb-ent-run-switch");
      if (!other) { if (line) line.remove(); return; }
      const key = [run.job_id, other.code].join();
      if (line && line.dataset.key === key) return;
      if (line) line.remove();
      line = el("div", "wb-ent-run-switch");
      line.id = "wb-ent-run-switch"; line.dataset.key = key;
      line.appendChild(el("span", "wb-sub", t(other.keeps ? "This entry is in {lang}, so it stays in {lang}." : "This entry is in {lang}; the new text is in another language.", { lang: other.own })));
      line.appendChild(btn(t("Write it in {lang} instead", { lang: other.name }), () => start({ step: run.step, field: run.field || "", how: run.how || "", wish: run.wish || "", output_language: other.code })));
      $("wb-ent-run").after(line);
    }

    // ── one field ──
    async function offer(field, action, index) {
      const q = ui.queue(), d = ui.draft();
      if (!(await q.flush())) { local = t("The draft is not saved yet. Try again in a moment."); draw(); return; }
      const body = { field, action, rev: q.revs()[keyOf(field)] || 0 };
      if (index != null) body.index = index;
      const r = await call("POST", "/entity-drafts/" + d.id + "/offer", body);
      if (ui.queue() !== q) return;
      if (!r.ok) {
        local = t(r.data.detail || "Could not do that");
        const fresh = await call("GET", "/entity-drafts/" + d.id);
        if (ui.queue() !== q) return;
        if (fresh.ok) ui.adopt(fresh.data.draft); else draw();
        return;
      }
      local = null;
      ui.adopt(r.data.draft);
    }

    const labelOf = (box) => { const l = box.querySelector("label"); return l ? l.textContent.replace("*", "").trim() : ""; };

    // every text field gets its label and ✨ in one line
    function head(box) {
      let h = box.querySelector(":scope > .wb-ent-head");
      if (h) return h;
      const label = box.querySelector(":scope > label");
      if (!label) return null;
      h = el("div", "wb-ent-head");
      box.insertBefore(h, label);
      const mark = el("span", "wb-ent-aimark", "AI");
      mark.title = t("Written by the AI and not edited since");
      mark.hidden = true;
      const star = el("button", "new-chat-btn wb-ent-star", "✨");
      star.type = "button";
      star.setAttribute("aria-label", t("AI help: {field}", { field: labelOf(box) }));
      star.setAttribute("aria-expanded", "false");
      star.onclick = () => { sheet = sheet === box.dataset.field ? null : box.dataset.field; wish = ""; draw(true); };
      h.append(label, mark, star);
      return h;
    }

    function sheetFor(field) {
      const panel = el("div", "wb-ent-sheet");
      const row = el("div", "wb-ent-actions");
      const input = el("input", "wb-input");
      input.type = "text"; input.maxLength = 500; input.value = wish;
      input.placeholder = t("Your own wish (optional)");
      input.setAttribute("aria-label", t("Your own wish (optional)"));
      input.oninput = () => { wish = input.value; };
      HOWS.forEach(([how, label]) => {
        const b = btn(label, () => start({ step: "field", field, how, wish: input.value }));
        b.dataset.how = how;
        row.appendChild(b);
      });
      panel.append(row, input);
      return panel;
    }

    function offersFor(field) {
      const d = ui.draft();
      const have = (d.offers || {})[field];
      const undo = (d.undo || []).includes(field);
      if (!have && !undo) return null;
      const box = el("div", "wb-ent-offer");
      if (have) {
        box.appendChild(el("strong", "", t("Suggestion")));
        if (have.note) box.appendChild(el("p", "wb-sub", t(have.note)));
        if (have.cut) box.appendChild(el("p", "wb-sub", t("The text stops early.")));
        const several = have.options.length > 1;
        have.options.forEach((o, i) => {
          const item = el("div", "wb-ent-option");
          item.appendChild(own(el("blockquote", "", typeof o === "string" ? o : JSON.stringify(o))));
          item.appendChild(btn(value(field).trim() ? "Use instead" : "Use", () => offer(field, "use", i)));
          if ((field === "body" || field === "gm_note") && value(field).trim()) item.appendChild(btn("Add below", () => offer(field, "add", i)));
          if (!several) item.appendChild(btn("Dismiss", () => offer(field, "dismiss")));
          box.appendChild(item);
        });
        if (several) box.appendChild(btn("Dismiss", () => offer(field, "dismiss")));
      }
      if (undo) box.appendChild(btn("Undo", () => offer(field, "undo")));
      return box;
    }

    function marks() {
      const q = ui.queue();
      if (!q) return;
      $("wb-ent-form").querySelectorAll(".wb-ent-aimark").forEach((m) => {
        const box = m.closest("[data-field]");
        const field = box.dataset.field;
        m.hidden = !(q.byAi(field) && value(field).trim());
      });
    }

    // `rebuild`: the form itself was redrawn, so what hangs under its fields goes back
    function drawFields(rebuild) {
      const d = ui.draft(), on = ready();
      const boxes = HELPED.map(boxOf).concat(Array.from($("wb-ent-form").querySelectorAll(".wb-ent-tfield"))).filter((b) => b && head(b));
      const state = JSON.stringify([d.offers, d.undo, sheet, on, busy(), boxes.map((b) => [b.dataset.field, !!value(b.dataset.field).trim()])]);
      const there = boxes.every((b) => !((d.offers || {})[b.dataset.field] || sheet === b.dataset.field) || b.querySelector(":scope > .wb-ent-offer, :scope > .wb-ent-sheet"));
      if (state === shown && there && !rebuild) return;
      shown = state;
      boxes.forEach((box) => {
        const field = box.dataset.field;
        const star = box.querySelector(".wb-ent-star");
        star.hidden = !on;
        star.setAttribute("aria-expanded", String(sheet === field));
        let panel = box.querySelector(":scope > .wb-ent-sheet");
        if (sheet !== field || !on) { if (panel) panel.remove(); panel = null; }
        else if (!panel) { panel = sheetFor(field); box.appendChild(panel); }
        if (panel) panel.querySelectorAll("button[data-how]").forEach((b) => { b.disabled = busy() || (b.dataset.how !== "suggest" && !value(field).trim()); });
        const old = box.querySelector(":scope > .wb-ent-offer");
        if (old) old.remove();
        const offers = offersFor(field);
        if (offers) box.appendChild(offers);
      });
    }

    // the project's "Answer in", the same value as the composer's
    const language = root.ndWbLanguage ? root.ndWbLanguage.control($("wb-ent-set-language"), {
      onChange: async (value) => {
        ui.world().output_language = value;
        root.ndWbLanguage.load(value);
        drawSettings();
        const r = await call("POST", "/wb-settings", { output_language: value });
        if (!r.ok) { local = t(r.data.detail || "Could not save the settings"); draw(); }
      },
    }) : null;
    if (language) root.addEventListener("nd-wb-language", (e) => {
      const w = ui.world();
      if (w && w.settings) { w.output_language = e.detail; language.set(e.detail); }
    });
    // "Look at pictures": the project's, the same value as the composer's
    $("wb-ent-set-look").addEventListener("change", async () => {
      const value = $("wb-ent-set-look").value;
      ui.world().look_pictures = value;
      if (root.wbPictures) root.wbPictures.load(value);
      drawSettings();
      const r = await call("POST", "/wb-settings", { look_pictures: value });
      if (!r.ok) { local = t(r.data.detail || "Could not save the settings"); draw(); }
    });
    // ── the idea step: settings, and whether there is an AI at all ──
    function drawSettings() {
      const s = ui.world().settings || {};
      const words = [];
      if (language) {
        language.set(ui.world().output_language || "auto");
        const chosen = $("wb-ent-set-language").selectedOptions[0];
        if (chosen) words.push(chosen.textContent);
      }
      document.querySelectorAll("#wb-ent [data-ent-setting]").forEach((select) => {
        select.value = String(s[select.dataset.entSetting]);
        const chosen = select.options[select.selectedIndex];
        if (chosen) words.push(chosen.textContent);
      });
      $("wb-ent-set-look").value = ui.world().look_pictures || "auto";
      if (root.wbBatch) root.wbBatch.drawWriter($("wb-ent-writer"), ui.world().writers);
      $("wb-ent-settings-line").textContent = t("Settings") + ": " + words.join(" · ");
    }
    function drawAvailability() {
      const state = ui.world().ai || {};
      const on = ready();
      $("wb-ent-write").disabled = !on || busy();
      const asks = (ui.world().settings || {}).questions !== false;
      const have = !!(ui.draft().ask || {}).ask;
      $("wb-ent-askq").hidden = !asks && !have;
      // questions already there can be looked at with no AI
      $("wb-ent-askq").disabled = !have && (!on || running());
      $("wb-ent-askq").className = on && asks ? "save-chat-btn wb-ent-primary" : "new-chat-btn";
      $("wb-ent-write").className = on && !asks ? "save-chat-btn wb-ent-primary" : "new-chat-btn";
      $("wb-ent-off").hidden = on;
      $("wb-ent-off-form").hidden = on;
      $("wb-ent-off-why").textContent = on ? "" : t(state.reason || "The AI is not available");
      // with no AI the form is the way in
      $("wb-ent-by-hand").className = on ? "new-chat-btn" : "save-chat-btn wb-ent-primary";
    }

    function draw(rebuild) {
      if (!ui.draft() || !ui.queue() || ui.draft().status === "created") return;
      drawRun();
      drawAvailability();
      drawFields(rebuild);
      marks();
      ui.drawQuestions();
      ui.drawIdeas();
      poll();
    }

    document.querySelectorAll("#wb-ent [data-ent-setting]").forEach((select) => {
      select.onchange = async () => {
        const key = select.dataset.entSetting;
        const v = key === "words" ? Number(select.value) : key === "questions" ? select.value === "true" : select.value;
        ui.world().settings[key] = v;
        drawSettings();
        draw();
        const r = await call("POST", "/wb-settings", { entity_tab: { [key]: v } });
        if (!r.ok) { local = t(r.data.detail || "Could not save the settings"); draw(); }
      };
    });
    $("wb-ent-write").onclick = () => {
      ui.go("form");
      // on an entity that exists only the description is rewritten, as a suggestion under it
      if (ui.draft().target_id) start({ step: "field", field: "body", how: value("body").trim() ? "improve" : "suggest" });
      else start({ step: "write" });
    };

    return {
      draw, start, ready, running, busy,
      // the ✨ sheet of one field, opened from elsewhere
      openSheet(field) { sheet = field; wish = ""; draw(true); },
      open() { shown = ""; local = null; sheet = null; $("wb-ent-run-buttons").dataset.have = ""; drawSettings(); draw(true); },
      leave() { clearTimeout(timer); timer = null; },
    };
  };
})(typeof window !== "undefined" ? window : globalThis);
