"use strict";
// The Entities tab's Questions step (docs/ENTITIES_TAB_PLAN.md, 2.2): the Workbench's own question card (wbAsk), Skip (also while the model is still thinking),
// Ask others, the answers as one line with Change. The questions and the sent answers are on the server; what is picked but not sent yet is kept in this
// browser, so a reload loses nothing. The card is drawn again only when the questions or the answers change, never while the GM is picking.
(function (root) {
  if (typeof document === "undefined") return;

  root.wbEntAsk = function (ui) {
    const { $, t, el, btn, own, call, ai } = ui;
    let changing = false, cardSig = "", buttonSig = "", touched = {}, sending = false;

    const key = () => "wb-ent-picks-" + ui.pid() + "-" + ui.draft().id;
    const readPicks = () => { try { return JSON.parse(localStorage.getItem(key()) || "null") || {}; } catch (e) { return {}; } };
    const writePicks = (v) => { try { if (v) localStorage.setItem(key(), JSON.stringify(v)); else localStorage.removeItem(key()); } catch (e) { /* private window */ } };
    const ask = () => ui.draft().ask || {};
    const card = () => ask().ask || null;
    const form = () => $("wb-ent-q-card").querySelector("form.wb-ask");
    const note = () => { const f = form(); return (f && (f.querySelector('input[name="note"]') || {}).value) || ""; };
    const say = (text) => {
      const f = form(), inCard = f && f.querySelector(".wb-ask-error"), line = inCard || $("wb-ent-q-error");
      line.textContent = text;
      line.hidden = !text;
      if (text && line.scrollIntoView) line.scrollIntoView({ block: "nearest" });
    };

    // ── what is picked and not sent ──
    function keepPicks(qid) {
      const f = form();
      if (!f) return;
      if (qid) touched[qid] = true;
      const items = readPicks().items || {};
      root.wbAsk.values(f, card()).forEach((v) => {
        if (!touched[v.id]) return;
        const tog = f.querySelector('input[name="m-' + v.id + '"]');
        items[v.id] = { choices: v.choices, other: v.other, decide: v.decide, several: !!(tog && tog.checked) };
      });
      writePicks({ items, note: note() });
    }
    function restorePicks(f) {
      const have = readPicks();
      Object.keys(have.items || {}).forEach((qid) => {
        const fs = Array.from(f.querySelectorAll("fieldset.wb-ask-q")).find((n) => n.dataset.q === qid);
        if (!fs) return;
        const s = have.items[qid];
        const tog = fs.querySelector(".wb-ask-several input");
        if (tog && tog.checked !== !!s.several) { tog.checked = !!s.several; tog.dispatchEvent(new Event("change")); }
        fs.querySelectorAll('input[name^="q-"]').forEach((i) => { i.checked = (s.choices || []).includes(i.value); });
        fs.querySelector('input[name^="o-"]').value = s.other || "";
        const decide = fs.querySelector('input[name^="d-"]');
        if (decide) decide.checked = !!s.decide;
        touched[qid] = true;
        fs.dispatchEvent(new Event("change", { bubbles: true }));
      });
      const n = f.querySelector('input[name="note"]');
      if (n && have.note) n.value = have.note;
    }

    // ── to the server ──
    async function send(body) {
      if (sending) return;
      const q = ui.queue(), d = ui.draft();
      sending = true;
      const buttons = Array.from($("wb-ent-questions").querySelectorAll("button[type=submit], .wb-ask-skip, .wb-ask-accept, .wb-ent-q-skip"));
      buttons.forEach((b) => { b.disabled = true; });
      try {
        const r = await call("POST", "/entity-drafts/" + d.id + "/answers", body);
        if (ui.queue() !== q) return;
        if (!r.ok) {
          if (r.status === 409) {
            const fresh = await call("GET", "/entity-drafts/" + d.id);
            if (ui.queue() !== q) return;
            if (fresh.ok) ui.adopt(fresh.data.draft);
          }
          say(t(r.data.detail || "Could not reach the server. Your answers are still here: try again."));
          return;
        }
        writePicks(null);
        touched = {};
        changing = false;
        cardSig = "";
        ui.adopt(r.data.draft);
        $("wb-ent-questions").scrollIntoView({ block: "nearest" });
      } finally {
        sending = false;
        buttons.forEach((b) => { b.disabled = false; });
      }
    }
    const skip = () => send({ skip: true });
    function payload() {
      return root.wbAsk.collect(root.wbAsk.values(form(), card()), note());
    }
    function others() {
      const f = form();
      const keep = f ? root.wbEnt.picks(root.wbAsk.values(f, card()), touched, ask().answers) : [];
      changing = false;
      ai.start({ step: "questions", how: "others", keep: root.wbAsk.collect(keep) });
    }
    function write() {
      ui.go("form");
      ai.start({ step: "write" });
    }

    // ── drawing ──
    function drawCard(state) {
      const box = $("wb-ent-q-card");
      const open = state === "open" || changing;
      const sig = JSON.stringify([ui.draft().id, ask().seq, state, changing, ask().answers]);
      if (sig === cardSig) return;
      cardSig = sig;
      box.replaceChildren();
      if (!card()) return;
      if (!open) {
        if (state !== "answered") return;
        const list = own(el("ul", "wb-ent-q-summary"));
        card().questions.forEach((q) => {
          const answer = root.wbAsk.summary({ questions: [Object.assign({}, q, { header: q.question })] }, ask().answers).slice(q.question.length + 2);
          const li = el("li");
          li.append(el("span", "wb-sub", q.question + " "), el("strong", "", answer || t("the AI decides")));
          list.appendChild(li);
        });
        if ((ask().answers || {}).note) list.appendChild(el("li", "", ask().answers.note));
        box.appendChild(list);
        return;
      }
      const answers = ask().answers || {};
      box.innerHTML = root.wbAsk.cardHtml(card(), { answers, change: changing, noRemember: true, skipLabel: "Skip questions" });
      const f = form();
      f.querySelectorAll("legend, .wb-ask-label, .wb-ask-desc").forEach(own);
      if (answers.note) f.querySelector('input[name="note"]').value = answers.note;
      root.wbAsk.enhance(f);
      restorePicks(f);
      const moved = (e) => { const fs = e.target.closest("fieldset.wb-ask-q"); keepPicks(fs && fs.dataset.q); };
      f.addEventListener("change", moved);
      f.addEventListener("input", moved);
      f.addEventListener("submit", (e) => {
        e.preventDefault();
        const body = payload();
        if (!root.wbAsk.validate(card(), body).ok) { say(t(root.wbAsk.NOTHING)); return; }
        say("");
        send(Object.assign(body, { seq: ask().seq }));
      });
      const skipButton = f.querySelector(".wb-ask-skip");
      if (skipButton) skipButton.onclick = skip;
      const accept = f.querySelector(".wb-ask-accept");
      if (accept) accept.onclick = () => send({ seq: ask().seq, accept_recommended: true, answers: root.wbAsk.collect(root.wbEnt.picks(root.wbAsk.values(f, card()), touched, ask().answers)).answers, note: note() });
      const cancel = f.querySelector(".wb-ask-cancel-change");
      if (cancel) cancel.onclick = () => { changing = false; writePicks(null); touched = {}; draw(); };
    }

    function drawButtons(state) {
      const on = ai.ready(), busy = ai.running(), has = !!card(), left = has ? ask().left : 0;
      const sig = JSON.stringify([ui.draft().id, state, changing, on, busy, has, left]);
      if (sig === buttonSig) return;
      buttonSig = sig;
      const primary = "save-chat-btn wb-ent-primary";
      const list = [];
      const add = (label, fn, cls, off) => { const b = btn(label, fn, cls); b.disabled = !!off; list.push(b); return b; };
      const change = (label) => add(label, () => { changing = true; draw(); });
      if (state === "thinking") {
        add("Skip questions", skip, "new-chat-btn wb-ent-q-skip");
      } else if (!changing) {
        const done = state === "answered" || state === "skipped";
        if (done && on) add("Write the draft", write, primary, busy);
        if (state === "answered") change("Change");
        if (state === "skipped" && has) change("Answer after all");
        if (!has && on) add("Ask me questions", () => ai.start({ step: "questions" }), state === "none" ? primary : "new-chat-btn", busy);
        if (has && left > 0 && on) add(done ? "Ask more questions" : "Ask others", others, "new-chat-btn", busy);
        if (state !== "open") add("Go to the form", () => ui.go("form"));
      }
      $("wb-ent-q-buttons").replaceChildren(...list);
    }

    function draw() {
      if (!ui.draft() || !ui.queue()) return;
      const state = root.wbEnt.askState(ask(), ui.draft().run);
      if (state === "open" || state === "thinking") changing = false;
      const general = $("wb-ent-q-note");
      const why = card() && ask().general ? t(ask().general) : "";
      if (general.textContent !== why) general.textContent = why;
      general.hidden = !why;
      const line = $("wb-ent-q-state");
      const text = state === "thinking" ? t("The AI is preparing questions…") : state === "skipped" ? t("Skipped: the AI decides.") : state === "none" ? t("No questions yet.") : state === "answered" && !changing ? t("Your answers:") : "";
      if (line.textContent !== text) line.textContent = text;
      line.hidden = !text;
      drawCard(state);
      drawButtons(state);
    }

    $("wb-ent-askq").onclick = () => {
      ui.go("questions");
      if (!card()) ai.start({ step: "questions" });
    };

    return {
      draw,
      open() {
        changing = false; cardSig = ""; buttonSig = ""; touched = {};
        $("wb-ent-q-error").hidden = true;
        $("wb-ent-q-card").replaceChildren();
      },
    };
  };
})(typeof window !== "undefined" ? window : globalThis);
