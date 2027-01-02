"use strict";
// The Workbench's Chat tab: talk to the AI about the project's world. Every message first looks up the best-matching passages of the project's sources
// (POST /api/ai/projects/{id}/evidence: the built-in world groups and the sources you added), sends them with your question as numbered evidence, and
// the answer cites them as [S1], [S2] ... (hover a citation to read the passage; click it to open the page). Chats are kept per project on the server.
(function (root) {
  const $ = (id) => document.getElementById(id);
  const API = (pid, path) => "/api/ai/projects/" + pid + path;
  const HISTORY = 14;          // how many earlier messages go with each question
  let pid = null, chatId = null, messages = [], busy = false;
  let webWired = false;
  // (WB-46) a long chat opens with its newest page: where the loaded messages start, how many there are, how many summaries it holds
  let chatMeta = { start: 0, total: 0, summaries: 0 };
  let askFirst = false;         // the composer's "Ask me first": one message only
  let createOn = false;         // the composer's "✨ Create": the next message makes a new entity as a draft (one message only; a request to create something switches it on by itself, server side)
  let pasteReady = false;       // the composer's "Write as entity text": one message only (a request to write an entity switches it on by itself, server side)

  // Markdown, tables and charts: workbench-markdown.js / workbench-chart.js (pure, shared with the node tests)
  const md = (text, cites) => root.wbMarkdown.render(text, cites, { pid });
  let chatProjectSeq = 0, chatOpenSeq = 0;

  // where a cited source lives, for the chip's link
  function urlFor(c) {
    const ref = c.ref || "";
    if (c.kind === "entity" && /^\d+$/.test(ref)) return "/entity/" + ref;
    if (c.kind === "quest" && /^\d+$/.test(ref)) return "/quests/" + ref;
    if (c.kind === "session" && /^\d+$/.test(ref)) return "/sessions/" + ref;
    if (c.kind === "fact") return "/facts";
    if (c.kind === "rule") return "/rules";
    if (c.kind === "web" && /^https?:\/\//.test(ref)) return ref;
    return "";
  }

  async function json(method, url, body) {
    const r = await fetch(url, { method, credentials: "same-origin", headers: { "Content-Type": "application/json" }, body: body === undefined ? undefined : JSON.stringify(body) });
    const d = await r.json().catch(() => ({}));
    return { ok: r.ok, status: r.status, data: d };
  }

  // ── paste-ready text: Copy and "Put into…" on each nd-text block (WB-28) ──
  let pickerCache = null;
  async function entityPicker() {
    if (pickerCache) return pickerCache;
    const r = await json("GET", "/api/entities/picker");
    pickerCache = (r.data && r.data.entities) || [];
    return pickerCache;
  }
  function copyText(text) {
    if (navigator.clipboard && navigator.clipboard.writeText) return navigator.clipboard.writeText(text).then(() => true, () => false);
    const ta = document.createElement("textarea"); ta.value = text; ta.style.cssText = "position:fixed;opacity:0"; document.body.appendChild(ta); ta.select();
    let ok = false; try { ok = document.execCommand("copy"); } catch (_) { ok = false; } ta.remove();
    return Promise.resolve(ok);
  }
  // the fields of the answer (or variant) this block belongs to, read from the page so a variant's tab gives that variant's text
  function blocksAround(el) {
    const scope = el.closest(".wb-vpanel") || el.closest(".wb-msg-body") || el.closest(".wb-msg") || el.parentNode;
    return Array.from(scope.querySelectorAll(".wb-paste")).map((b) => ({ field: b.dataset.field, text: (b.querySelector(".wb-paste-text") || {}).textContent || "" }));
  }
  // (WB-43) applyNow: the staged draft is applied at once through the same route as the Apply button (revision history, undo in Drafts & Changes, GM-only)
  async function stagePaste(payload, title, ref, applyNow) {
    const op = "paste-" + Date.now().toString(36) + Math.random().toString(36).slice(2, 8);
    const r = await json("POST", API(pid, "/changes"), { operation_id: op, kind: "entity", action: ref ? "update" : "create", ref: ref ? String(ref) : "", title, payload });
    if (!r.ok || !applyNow) return r;
    const ch = ((r.data && r.data.changes) || []).find((c) => c.operation_id === op);
    if (!ch) { r.ok = false; r.data = { detail: "It was staged but could not be found to apply; open Drafts & Changes." }; return r; }
    const a = await json("POST", API(pid, "/changes/" + encodeURIComponent(ch.id) + "/apply"), {});
    if (!a.ok) { a.applyFailed = true; return a; }
    a.applied = true;
    if (typeof loadProjectChanges === "function") loadProjectChanges(pid);
    return a;
  }
  // (WB-43) "Put into…": the picker, diff preview, modes and bulk live in workbench-put-ui.js; the server composes the final text
  function putPanel(block) {
    initPutUi();
    if (root.wbPutUi) root.wbPutUi.panel(block, blocksAround(block), block.dataset.field);
  }
  function openChangesPanel() {
    if (typeof showProjectWorkbenchPanel === "function") showProjectWorkbenchPanel("changes");
    if (typeof loadProjectChanges === "function") loadProjectChanges(pid);
  }
  function initPutUi() {
    if (!root.wbPutUi) return;
    root.wbPutUi.init({
      json, api: (path) => API(pid, path), chatId: () => chatId, kinds: () => null,
      writePolicy: () => { const e = $("project-write-policy-input"); return e ? e.value : "propose_only"; },
      openChanges: openChangesPanel,
      refreshChanges: () => { if (typeof loadProjectChanges === "function") loadProjectChanges(pid); },
    });
  }
  // the composer shortcut ("put this into Barracks", "create it as a location"): the last answer, a confirm card, never a silent write
  function lastAnswer() {
    for (let i = messages.length - 1; i >= 0; i--) { const m = messages[i]; if (m.role === "assistant" && m.content && m.state !== "running" && m.state !== "waiting") return m; }
    return null;
  }
  async function putShortcut(text) {
    if (!root.wbPut || !root.wbPutUi) return false;
    const intent = root.wbPut.detectIntent(text);
    const m = intent && lastAnswer();
    if (!m) return false;
    const blocks = root.wbPaste.blocks(m.content).filter((b) => b.field !== root.wbPaste.NOTES);
    const pick = intent.target ? blocks.find((b) => root.wbPut.targetFor(b.field) === intent.target) : null;
    const chosen = pick || blocks[0] || null;
    const body = chosen ? chosen.text : root.wbPaste.clean(m.content.replace(/\[\[[^\]]*\]\]/g, ""));
    if (!body) return false;
    const log = $("wb-chat-log");
    const u = document.createElement("div"); u.className = "wb-msg wb-msg-user"; const ub = document.createElement("div"); ub.className = "wb-msg-body"; ub.textContent = text; u.appendChild(ub);
    log.appendChild(u);
    initPutUi();
    const card = await root.wbPutUi.card(intent, body, chosen ? chosen.field : "description");
    log.appendChild(card); log.scrollTop = log.scrollHeight;
    return true;
  }
  // (WB-13) the chip of a draft the chat staged: Review opens Drafts & Changes, Create/Apply writes it (GM-only until turned on), Discard drops it; the result stays on the chip
  async function draftClick(e) {
    const btn = e.target.closest && e.target.closest(".wb-draft-btn");
    if (!btn) return;
    const chip = btn.closest(".wb-draft-chip");
    if (!chip) return;
    const cid = chip.dataset.cid, out = chip.querySelector(".wb-draft-result");
    const say2 = (t) => { if (out) out.textContent = " " + t; };
    if (btn.dataset.act === "review") {
      if (typeof showProjectWorkbenchPanel === "function") showProjectWorkbenchPanel("changes");
      if (typeof loadProjectChanges === "function") loadProjectChanges(pid);
      return;
    }
    const buttons = Array.from(chip.querySelectorAll(".wb-draft-btn"));
    buttons.forEach((b) => { b.disabled = true; });
    let r = null;
    try { r = await json("POST", API(pid, "/changes/" + encodeURIComponent(cid) + "/" + (btn.dataset.act === "apply" ? "apply" : "discard")), {}); } catch (_) { r = null; }
    if (r && r.ok) {
      const mine = chip.dataset.kind === "note" && ((r.data && r.data.changes) || []).find((c) => String(c.id) === String(cid));
      const added = mine && mine.checks && mine.checks.applied && mine.checks.applied.visible ? "Note added. Players can see it." : "Note added (GM only).";
      say2(btn.dataset.act !== "apply" ? "Discarded." : chip.dataset.kind === "note" ? added : "Created, hidden from players. Turn it on in the entity if you want them to see it.");
      buttons.forEach((b) => { b.hidden = b.dataset.act !== "review"; b.disabled = false; });
      if (typeof loadProjectChanges === "function") loadProjectChanges(pid);
    } else {
      say2((r && r.data && r.data.detail) || "That did not work. Open Review to see why.");
      buttons.forEach((b) => { b.disabled = false; });
    }
  }
  function pasteClick(e) {
    const btn = e.target.closest && e.target.closest(".wb-paste-btn[data-paste]");
    if (!btn) return;
    const block = btn.closest(".wb-paste");
    if (!block) return;
    if (btn.dataset.paste === "copy") {
      const text = (block.querySelector(".wb-paste-text") || {}).textContent || "";
      copyText(text).then((ok) => { const old = btn.textContent; btn.textContent = ok ? "Copied" : "Press Ctrl+C"; setTimeout(() => { btn.textContent = old; }, 1500); });
    } else if (btn.dataset.paste === "view") { pasteRaw = !pasteRaw; document.querySelectorAll(".wb-paste-md").forEach((b) => showPasteView(b, pasteRaw)); }
    else if (btn.dataset.paste === "put") putPanel(block);
  }

  // ── the conversation on screen ──
  function bubble(m, i) {
    if (root.wbCompact && root.wbCompact.isSummary(m)) return summaryBubble(m, i);
    const wrap = document.createElement("div");
    wrap.className = "wb-msg wb-msg-" + m.role;
    wrap.dataset.msg = String(i);
    // (WB-27) an answer that a revised one replaced (the GM changed their answers): kept in the chat, greyed, with a note
    if (m.replaced) { wrap.classList.add("wb-msg-replaced"); const n = document.createElement("div"); n.className = "wb-msg-replaced-note"; n.textContent = "Replaced by the revised answer below."; wrap.appendChild(n); }
    const body = document.createElement("div");
    body.className = "wb-msg-body";
    if (m.role === "assistant") {
      // when the answer came as variants, the tabs hold the text: showing the content too would repeat one of them
      const asVariants = root.wbVariants && Array.isArray(m.variants) && m.variants.length;
      let text = m._live ? m._live.intro : m.content;
      // (QC-1) the "I asked the GM:" header the model copies from its history is never shown (with a card or without)
      if (text && root.wbAsk && root.wbAsk.stripMeta && m.state !== "running") text = root.wbAsk.stripMeta(text).text;
      const dup = asVariants && m.variants.some((v) => (v.content || "") === (text || ""));
      body.innerHTML = text && !dup ? md(text, m.citations) : (m.state === "running" && !asVariants ? '<span class="wb-dots"><span></span><span></span><span></span></span>' : "");
      // a failed turn: the same "open Studio" hint a failed answer always had
      const h = (m.state === "error" || m.state === "interrupted") && m.error && window.ndStudioHint && window.ndStudioHint.hint(m.error);
      if (h) { const a = document.createElement("a"); a.href = h.href; a.textContent = " — " + h.label; body.appendChild(a); }
    } else body.textContent = m.content;
    wrap.appendChild(body);
    if (chatId && m.state !== "running" && m.state !== "waiting" && m.content && root.wbCompact) { const st = starButton(m, i); wrap.classList.toggle("wb-msg-starred", !!m.starred); wrap.insertBefore(st, wrap.firstChild); }
    // the takes first, and the questions the AI stopped on under them (workbench-ask.js): an answer card, or what was answered
    if (m.role === "assistant" && root.wbVariants && Array.isArray(m.variants) && m.variants.length) wrap.appendChild(variantsBlock(m, i));
    if (m.role === "assistant" && m.ask && root.wbAsk) wrap.appendChild(askCard(m));
    if (m.role === "assistant" && m._prose && root.wbAsk) wrap.appendChild(proseCard(m));
    if (m.role === "user" && m.attachments && m.attachments.length && typeof ndAiRenderAttachmentChips === "function") wrap.appendChild(ndAiRenderAttachmentChips(m.attachments));
    if (m.role === "user" && m.used) wrap.appendChild(usedLine(m.used));
    if (m.role === "assistant") {
      if (m.ms) {
        const meta = document.createElement("div"); meta.className = "wb-msg-meta";
        meta.textContent = (m.ms / 1000).toFixed(m.ms < 10000 ? 1 : 0) + " s" + (m.think && m.think !== "off" ? " · think: " + m.think : "") + ((m.citations || []).some((c) => c.kind !== "web") ? " · " + m.citations.filter((c) => c.kind !== "web").length + " passages read" : "") + (m.sampling ? " · " + m.sampling : "") + (m.model_tier ? " · " + m.model_tier : "") + (m.speed ? " · " + m.speed : "");
        wrap.appendChild(meta);
      }
      if (m.notes) {
        const d = document.createElement("details"); d.className = "wb-notes";
        const sm = document.createElement("summary"); sm.textContent = "🧠 Working notes (" + (m.think || "think") + ")";
        const pre = document.createElement("div"); pre.className = "wb-notes-body"; pre.textContent = m.notes;
        d.append(sm, pre); wrap.appendChild(d);
      }
      const guideNote = m.image_guide && root.wbImage ? root.wbImage.note(m.image_guide) : null;
      if (guideNote) wrap.appendChild(guideNote);
      const styleNote = m.style_guide && root.wbStyle ? root.wbStyle.note(m.style_guide) : null;
      if (styleNote) wrap.appendChild(styleNote);
      const primaryNote = m.primary && root.wbTags ? root.wbTags.note(m.primary, !!m.ask) : null;
      if (primaryNote) wrap.appendChild(primaryNote);
      const pictureNote = m.pictures && root.wbPictures ? root.wbPictures.line(m.pictures, pid, say) : null;
      if (pictureNote) wrap.appendChild(pictureNote);
      const nomore = Array.isArray(m.ask_diag) ? m.ask_diag.find((x) => /^No more questions needed/.test(x)) : "";
      if (nomore) { const n = document.createElement("p"); n.className = "wb-ask-nomore"; n.textContent = String(nomore); wrap.appendChild(n); }
      // (QC-1) why a question was not a card (what was filtered, what could not be read): readable, never hidden
      if (Array.isArray(m.ask_diag) && m.ask_diag.filter((x) => !/^No more questions needed/.test(x)).length) {
        const d = document.createElement("details"); d.className = "wb-ask-diag";
        const sm = document.createElement("summary"); const dl = m.ask_diag.filter((x) => !/^No more questions needed/.test(x));
        sm.textContent = "About the questions (" + dl.length + ")";
        const ul = document.createElement("ul"); dl.forEach((x) => { const li = document.createElement("li"); li.textContent = String(x); ul.appendChild(li); });
        d.append(sm, ul); wrap.appendChild(d);
      }
      const webNote = m.web && root.wbWeb ? root.wbWeb.note(m.web) : null;
      if (webNote) wrap.appendChild(webNote);
      const used = (m.citations || []).filter((c) => new RegExp("\\[[^\\]]*\\b" + c.id + "\\b").test(m.content));
      if (used.length) {
        const row = document.createElement("div");
        row.className = "wb-msg-cites";
        row.appendChild(document.createTextNode("Evidence: "));
        used.forEach((c) => {
          const a = document.createElement(c.url ? "a" : "span");
          a.className = "wb-cite"; a.textContent = "[" + c.id + "] " + (c.kind === "web" ? "🌐 " : "") + c.title;
          if (c.url) { a.href = c.url; a.target = "_blank"; a.rel = "noopener"; }
          a.title = (c.excerpt || "").slice(0, 400);
          row.appendChild(a);
        });
        wrap.appendChild(row);
      }
      if (m.state !== "running") sourceNotes(m).forEach((n) => wrap.appendChild(n));
      const bar = document.createElement("div");
      bar.className = "wb-msg-actions";
      const mk = (label, title, fn) => { const b = document.createElement("button"); b.type = "button"; b.textContent = label; b.title = title; b.onclick = fn; bar.appendChild(b); };
      mk("Copy", "Copy the answer", () => { try { navigator.clipboard.writeText(m.content); } catch (e) { /* no clipboard */ } });
      mk("Save to Reports", "Keep this answer, with its evidence, in the Reports tab", async (e) => {
        e.target.disabled = true;
        const q = messages.slice(0, i).reverse().find((x) => x.role === "user");
        await json("POST", API(pid, "/artifacts"), { kind: "chat", title: "Chat: " + (q ? q.content.slice(0, 70) : "answer"), body: m.content, citations: (m.citations || []).map((c) => ({ id: c.id, title: c.title, excerpt: c.excerpt })) });
        e.target.textContent = "Saved";
        if (typeof loadProjectReports === "function") loadProjectReports(pid);
      });
      if (m.state !== "running") { const tb = themeBar(m); if (tb) wrap.appendChild(tb); }
      if (m.drift && m.state !== "running") wrap.appendChild(driftBar(m, i === messages.length - 1));
      if (i === messages.length - 1 && m.state !== "running") { const lb = lengthBar(m); if (lb) wrap.appendChild(lb); }
      if (i === messages.length - 1) {
        // (WB-19) questions the model wrote as plain text can be answered with taps, on any finished answer (variants have their own button)
        const noVariants = !(Array.isArray(m.variants) && m.variants.length);
        const pr = noVariants && m.state !== "running" && !askWaiting(m) && !m._prose && root.wbAsk && root.wbAsk.fromProse ? root.wbAsk.fromProse(m.content || "") : null;
        if (pr) mk("Answer as a card", "Answer the questions in this message with taps", () => { m._prose = { ask: pr.ask, from: "" }; render(); });
        // (QC-1) questions that did not parse as a tail list: a visible button reads them loosely, or says clearly that it could not
        const maybe = !pr && noVariants && m.state !== "running" && !askWaiting(m) && !m._prose && root.wbAsk && root.wbAsk.looksLikeQuestions && root.wbAsk.looksLikeQuestions(m.content || "");
        if (maybe) mk("Make this a question card", "This message seems to ask you questions: turn them into a card you can answer with taps", () => {
          const loose = root.wbAsk.fromProse(m.content || "", true);
          if (loose) { m._prose = { ask: loose.ask, from: "" }; m._proseErr = ""; } else m._proseErr = "I could not find questions I can turn into a card in this message.";
          render();
        });
        if (m._proseErr && !m._prose) {
          const er = document.createElement("div"); er.className = "wb-ask-fail"; er.setAttribute("role", "alert");
          er.append(document.createTextNode(m._proseErr + " "));
          const again = document.createElement("button"); again.type = "button"; again.className = "wb-ask-fail-ask"; again.textContent = "Ask the AI to put them on a card";
          again.onclick = () => { m._proseErr = ""; if (!busy) ask("Please put the questions you need answered into one question card (one nd-ask block), not into plain text."); };
          er.appendChild(again); wrap.appendChild(er);
        }
        if (m.state === "interrupted" && m.turn) mk("▶ Resume saved answer", "Continue from the partial text the server saved", () => resumeInterruptedTurn(m));
        mk("↻ Regenerate", "Ask the same question again", () => { if (!busy) regenerate(); });
        const lv = (typeof _wbLevels !== "undefined" ? _wbLevels : []), at = lv.indexOf(wbThink());
        if (at >= 0 && at < lv.length - 1) mk("↻ Think deeper (" + lv[at + 1] + ")", "Ask again at the next Think level up", () => { if (!busy) { wbThinkSet(lv[at + 1], true); regenerate(); } });
      }
      mk("Make drafts from this", "Read this answer and stage a draft for each new thing it describes (character, place, faction ...). GM-only drafts for you to review; nothing is published", async (ev) => {
        const btn = ev && ev.currentTarget;
        if (busy || (btn && btn.disabled)) return;
        // another model than the chat's writes them: Studio loads it first
        if (writers && writers.differ && root.wbBatch && !root.confirm(root.wbBatch.writerLines(writers).join("\n"))) return;
        const old = btn ? btn.textContent : ""; if (btn) { btn.disabled = true; btn.textContent = "Reading…"; }
        let r = null;
        try { r = await json("POST", API(pid, "/drafts/from-text"), Object.assign(makingWith(), { text: String(m.content || "").slice(0, 20000) })); } catch (_) { r = null; }
        if (btn) { btn.disabled = false; btn.textContent = old; }
        const chips = (r && r.ok && r.data && r.data.staged || []).map((d) => "[[draft:" + d.id + "|" + String(d.name || "").replace(/[|\]\n]/g, " ") + "|" + String(d.kind || "") + "|" + (d.flag || "") + "]]");
        const skipped = (r && r.data && r.data.skipped || []).map((d) => "[not staged: " + String(d.name || "").replace(/[\]\n]/g, " ") + " — " + String(d.reason || "").replace(/[\]\n]/g, " ") + "]");
        const out = r && r.ok ? (chips.length ? chips.join("\n\n") : "Nothing in this answer looked like a new entity.") + (skipped.length ? "\n\n" + skipped.join("\n") : "")
          : (r && r.data && r.data.detail) || "Could not make drafts. Is the AI set up?";
        const box = wrap.querySelector(".wb-from-text") || (() => { const d = document.createElement("div"); d.className = "wb-from-text"; wrap.insertBefore(d, bar); return d; })();
        box.innerHTML = md(out, []);
        // what was read for them, and which model wrote them
        if (r && r.ok) {
          const line = root.wbTags && root.wbTags.readLine(r.data.read);
          if (line) box.appendChild(line);
          const pics = root.wbPictures && root.wbPictures.line(r.data.pictures, pid, say);
          if (pics) box.appendChild(pics);
          if (root.wbBatch && r.data.model) { const p = document.createElement("p"); p.className = "wb-writer"; p.setAttribute("data-i18n-skip", ""); p.textContent = root.wbBatch.writerLines({ make: r.data.model }).join(" "); box.appendChild(p); }
        }
        if (chips.length && typeof loadProjectChanges === "function") loadProjectChanges(pid);
      });
      mk("Give to the agent…", "Give this to the agent as its goal: it researches the world first and stages drafts (entities, quests, facts ...) for you to review", () => {
        const g = $("project-agent-goal");
        if (g) g.value = "Using only what the world already says, stage drafts for what is described here (check the world first so nothing is duplicated):\n\n" + m.content.slice(0, 1500);
        if (typeof showProjectWorkbenchPanel === "function") showProjectWorkbenchPanel("agent");
      });
      wrap.appendChild(bar);
    }
    return wrap;
  }
  // ── the questions the AI stopped on ──
  // The card itself is workbench-ask.js (pure, node-tested); this is the wiring: read the form, send the
  // answers, and continue the same chat with the turn the server starts.
  // (WB-22) what the AI assumed, as one line: "Tone: Grim · Size: Small"
  function assumedLine(ask) {
    return ((ask && ask.questions) || []).map((q) => { const o = (q.options || []).find((x) => x.recommended); return o ? (q.header || q.id) + ": " + o.label : ""; }).filter(Boolean).join(" · ");
  }
  function askCard(m) {
    const wrapEl = document.createElement("div");
    wrapEl.className = "wb-ask-wrap";
    if (m.ask && m.ask.status === "assumed") {
      // a finished answer with its assumptions: collapsed, one tap to change them
      const d = document.createElement("details");
      d.className = "wb-assumed";
      const sm = document.createElement("summary");
      sm.textContent = "Assumed: " + assumedLine(m.ask) + " — change";
      d.appendChild(sm);
      const box = document.createElement("div");
      box.innerHTML = root.wbAsk.cardHtml(m.ask, { disabled: false, assumed: true });
      d.appendChild(box);
      const f = box.querySelector("form.wb-ask");
      if (f) f.addEventListener("submit", (e) => { e.preventDefault(); answerAsk(m, f, false); });
      if (f) root.wbAsk.enhance(f);
      if (m._assumedOpen) d.open = true;
      d.addEventListener("toggle", () => { m._assumedOpen = d.open; });
      wrapEl.appendChild(d);
      return wrapEl;
    }
    // (WB-34) an answered card can be edited: the answers come back as a form, and only what changed is sent
    const canChange = m.ask && m.ask.status === "answered" && !m.ask.assumed && m.ask.answers && Array.isArray(m.ask.answers.items) && m.turn;
    if (canChange && m._changing) {
      wrapEl.innerHTML = root.wbAsk.cardHtml(m.ask, { disabled: false, change: true, answers: m.ask.answers });
      const cf = wrapEl.querySelector("form.wb-ask");
      cf.addEventListener("submit", (e) => { e.preventDefault(); answerAsk(m, cf, false, false, false, true); });
      root.wbAsk.enhance(cf);
      const cancel = cf.querySelector(".wb-ask-cancel-change");
      if (cancel) cancel.onclick = () => { m._changing = false; render(); };
      return wrapEl;
    }
    wrapEl.innerHTML = root.wbAsk.cardHtml(m.ask, { disabled: !askWaiting(m), dismiss: true, answers: askWaiting(m) ? draftAnswers(m) : (m.ask && m.ask.answers) || m.answers, status: m.state });
    if (canChange) {
      const cb = document.createElement("button");
      cb.type = "button"; cb.className = "wb-ask-change"; cb.textContent = "Change answers"; cb.title = "Change an answer you gave: the AI revises its last answer with only what changed";
      cb.onclick = () => { m._changing = true; render(); };
      wrapEl.appendChild(cb);
    }
    const form = wrapEl.querySelector("form.wb-ask");
    if (form && askWaiting(m)) root.wbAsk.enhance(form);
    if (form && askWaiting(m)) {
      form.addEventListener("submit", (e) => { e.preventDefault(); answerAsk(m, form, false); });
      form.addEventListener("change", (e) => {
        if (e.target && e.target.closest && e.target.closest('fieldset[data-q="take"]')) m._takeTouched = true;
      });
      const accept = form.querySelector(".wb-ask-accept");
      if (accept) accept.onclick = () => answerAsk(m, form, false, false, true);
      const skip = form.querySelector(".wb-ask-skip");
      if (skip) skip.onclick = () => answerAsk(m, form, true);
      const dismiss = form.querySelector(".wb-ask-dismiss");
      if (dismiss) dismiss.onclick = () => answerAsk(m, form, false, true);
      form.addEventListener("keydown", (e) => {
        const fs = e.target.closest ? e.target.closest("fieldset") : null;
        const typing = e.target.tagName === "INPUT" && (e.target.type === "text" || e.target.type === "textarea");
        const opts = fs ? fs.querySelectorAll('input[name^="q-"]').length : 0;
        const act = root.wbAsk.keyAction(e, { options: opts, focusInQuestion: !!fs && !typing });
        if (!act) return;
        if (act.type === "submit") { e.preventDefault(); answerAsk(m, form, false); return; }
        const inputs = fs ? fs.querySelectorAll('input[name^="q-"]') : [];
        const el = inputs[act.n - 1];
        if (el) { e.preventDefault(); el.checked = true; el.dispatchEvent(new Event("change", { bubbles: true })); el.focus(); }
      });
    }
    return wrapEl;
  }
  // what a waiting card shows before the GM touched it: what they already ticked (kept across tab changes), and the open tab in the Take question
  function draftAnswers(m) {
    const kept = (m._draft && m._draft.items) || [];
    const items = kept.filter((x) => x.id !== "take" || m._takeTouched);
    const take = ((m.ask && m.ask.questions) || []).find((q) => q.id === "take");
    if (take && !m._takeTouched && Array.isArray(m.variants) && m.variants.length) {
      const at = Math.min(Math.max(0, m.tab | 0), m.variants.length - 1);
      const opt = (take.options || []).find((o) => o.label.charAt(0) === wbVariants.letter(at));
      if (opt) items.push({ id: "take", choices: [opt.label], other: "" });
    }
    return { items };
  }
  function saveDraft(m, i) {
    const form = document.querySelector('.wb-msg[data-msg="' + i + '"] form.wb-ask:not(.wb-ask-done)');
    if (form && m.ask) m._draft = { items: askValues(form, m.ask) };
  }
  // a local card for questions the model wrote as plain text inside a chosen take: its answers go as an ordinary message
  function proseCard(m) {
    const wrapEl = document.createElement("div");
    wrapEl.className = "wb-ask-wrap";
    wrapEl.innerHTML = root.wbAsk.cardHtml(m._prose.ask, { disabled: false });
    const form = wrapEl.querySelector("form.wb-ask");
    const ask_ = m._prose.ask;
    root.wbAsk.enhance(form);
    form.addEventListener("submit", (e) => {
      e.preventDefault();
      const payload = root.wbAsk.collect(askValues(form, ask_), (form.querySelector('input[name="note"]') || {}).value);
      if (!root.wbAsk.validate(ask_, payload).ok) { askError(form, root.wbAsk.NOTHING); return; }
      const from = m._prose.from;
      m._prose = null; render();
      if (!busy) ask(root.wbAsk.proseAnswerText(ask_, payload, from));
    });
    const skip = form.querySelector(".wb-ask-skip");
    if (skip) skip.onclick = () => { m._prose = null; render(); };
    return wrapEl;
  }
  function askWaiting(m) { return m.state === "waiting" && ((m.ask && m.ask.status) || "waiting") === "waiting"; }
  function askValues(form, ask) { return root.wbAsk.values(form, ask); }
  // (WB-29) a problem with the card is said IN the card (a phone does not show the line under the composer), and the card is never left stuck
  function askError(form, text) {
    say(text);
    const e = form && form.querySelector(".wb-ask-error");
    if (e) { e.textContent = text; e.hidden = !text; if (text && e.scrollIntoView) e.scrollIntoView({ block: "center", behavior: "smooth" }); }
  }
  function askBusy(form, on) { if (form) form.querySelectorAll("button").forEach((b) => { b.disabled = on; }); }
  async function answerAsk(m, form, skipped, dismissed, accept, change) {
    if (!pid || !m.turn) return;
    const answerPid = pid, answerProjectSeq = chatProjectSeq, answerChat = chatId;
    const body = { client_key: "a" + Date.now().toString(36) + Math.random().toString(36).slice(2, 10) };
    const cardForm = form || document.querySelector('.wb-msg[data-msg="' + messages.indexOf(m) + '"] form.wb-ask:not(.wb-ask-done)');
    if (accept && form) {
      // one tap: every question takes its recommended option; only the Take question keeps what the GM has open
      body.accept_recommended = true;
      const take = askValues(form, m.ask).filter((v) => v.id === "take" && v.choices.length);
      if (take.length) body.answers = root.wbAsk.collect(take).answers;
    } else if (!skipped && !dismissed && form) {
      const payload = root.wbAsk.collect(askValues(form, m.ask), (form.querySelector('input[name="note"]') || {}).value);
      const v = root.wbAsk.validate(m.ask, payload);
      if (!v.ok) { askError(form, root.wbAsk.NOTHING); return; }
      Object.assign(body, payload);
      const rem = askValues(form, m.ask).filter((v) => v.remember).map((v) => v.id);
      if (rem.length) body.remember = rem;
    }
    askError(cardForm, "");
    askBusy(cardForm, true);
    const cid = answerChat;
    let r;
    const url = API(answerPid, "/turns/" + m.turn + (dismissed ? "/cancel" : skipped ? "/skip" : change ? "/answer/change" : "/answer"));
    if (dismissed) {
      try { r = await json("POST", url, body); } catch (_) { r = null; }
    } else {
      r = await submitPending({
        kind: "answer",
        project_id: answerPid,
        chat_id: cid,
        url,
        body,
      }, () => pid === answerPid && chatId === cid && chatProjectSeq === answerProjectSeq,
      (attempt) => say("Connection lost… retry " + attempt + ". Your answers are saved locally."));
    }
    if (!r) {
      if (dismissed) { askBusy(cardForm, false); askError(cardForm, "Could not reach the server to dismiss these questions. Try again."); }
      return;
    }
    if (!r.ok) {
      // the server no longer waits for this card (answered elsewhere, superseded, stopped): show what it says, not a card that can never work
      if (r.status === 409 || r.status === 404) { say(""); if (cid) await open(cid); say((r.data && r.data.detail) || "Those questions are no longer waiting."); return; }
      askBusy(cardForm, false);
      askError(cardForm, (r.data && r.data.detail) || "The server refused the answers.");
      return;
    }
    if (r.data && r.data.unchanged) { askBusy(cardForm, false); if (change) { m._changing = false; render(); say("Nothing changed: the answer stays as it is."); return; } askError(cardForm, "Nothing changed: the answer stays as it is."); return; }
    m._changing = false;
    announce("");
    if (typeof dispatchEvent === "function") dispatchEvent(new Event("wb-asks-changed"));
    if (dismissed) { await open(cid); say("Questions dismissed. Write your next message."); return; }
    const tid = r.data.turn_id;
    await open(cid);                       // the answered card and the answer message come from the server
    if (chatId !== cid) return;            // another chat was opened meanwhile
    if (messages.some((x) => x && x.turn === tid)) return;   // the continuation already finished and is saved in the chat: a live bubble would double it
    if (follower && turnNow === tid) return;   // open() already found the continuing turn saved in the chat and follows it: a second bubble would stay empty
    const live = { role: "assistant", content: "", citations: [], think: wbThink(), state: "running" };
    messages.push(live);
    render();
    followTurn(tid);
  }
  function announce(text) {
    const el = $("wb-chat-ask");
    if (el) el.textContent = text || "";
  }
  // take the GM to the first option, but never steal focus from something they are using
  function focusAsk() {
    const ae = document.activeElement, input = $("wb-chat-input");
    if (ae && ae !== document.body && ae !== input) return;
    if (ae === input && input.value.trim()) return;
    const first = $("wb-chat-log") && $("wb-chat-log").querySelector(".wb-ask:not(.wb-ask-done) input");
    if (first) first.focus();
  }
  // ── the takes of one answer ──
  // Tabs (A · Steady, B · Sneaky …), one panel, and the four things the GM can do with them: use one,
  // rewrite one, combine a few, ask for more like one. Nothing is written to the world until a take is used.
  function variantsBlock(m, i) {
    const el = document.createElement("div");
    el.className = "wb-variants";
    const vs = m.variants || [];
    const writing = m.state === "running" && m.variant_at > vs.length;
    const active = Math.max(0, Math.min(Math.max(0, m.tab | 0), vs.length - (writing ? 1 : 0)));
    const tabs = document.createElement("div");
    tabs.className = "wb-vtabs";
    tabs.setAttribute("role", "tablist");
    tabs.setAttribute("aria-label", "Answers to choose from");
    const mkTab = (label, selected, onSelect, key) => {
      const b = document.createElement("button");
      b.type = "button"; b.className = "wb-vtab"; b.setAttribute("role", "tab"); b.id = "wb-vtab-" + i + "-" + key;
      b.textContent = label;
      b.setAttribute("aria-selected", selected ? "true" : "false");
      b.tabIndex = selected ? 0 : -1;
      if (onSelect) b.onclick = onSelect; else b.disabled = true;
      b.onkeydown = (e) => {
        const n = wbVariants.keyNav(e.key, active, vs.length + (writing ? 1 : 0));
        if (n === active) return;
        e.preventDefault();
        saveDraft(m, i); m.tab = n; render();
        const t = document.getElementById("wb-vtab-" + i + "-" + (n === vs.length ? "w" : n));
        if (t) t.focus();
      };
      tabs.appendChild(b);
    };
    vs.forEach((v, k) => mkTab(wbVariants.tabLabel(v, k, m.chosen), k === active && !writing, () => { saveDraft(m, i); m.tab = k; render(); }, k));
    if (writing) mkTab("Writing variant " + Math.min(m.variant_at, (m.variantsTotal || vs.length + 1)) + "…", true, null, "w");
    el.appendChild(tabs);
    const v = writing ? { label: "", content: m.writingText != null ? m.writingText : (m.content || "") } : (vs[active] || {});
    const panel = document.createElement("div");
    panel.className = "wb-vpanel";
    panel.setAttribute("role", "tabpanel");
    panel.setAttribute("aria-labelledby", "wb-vtab-" + i + "-" + (writing ? "w" : active));
    panel.innerHTML = v.content ? md(v.content, m.citations) : (v.error ? "⚠ " + wbAsk.esc(v.error) : '<span class="wb-dots"><span></span><span></span><span></span></span>');
    // (WB-25) two takes side by side with what differs marked, or this take as editable text
    const readable = vs.filter((x) => x.state !== "error" && x.content);
    if (!writing && m.cmp && readable.length > 1) el.appendChild(compareView(m, vs, active));
    else if (!writing && m.editing === v.n && !v.draft && m.chosen !== v.n) el.appendChild(editView(m, v));
    else el.appendChild(panel);
    const meta = wbVariants.metaText(v);
    if (meta) {
      const line = document.createElement("div");
      line.className = "wb-msg-meta";
      line.textContent = meta;
      el.appendChild(line);
    }
    if (writing) return el;
    const picks = m.picks || (m.picks = []);
    const row = document.createElement("div");
    row.className = "wb-vpicks";
    vs.forEach((x, k) => {
      const l = document.createElement("label");
      const c = document.createElement("input");
      c.type = "checkbox"; c.checked = picks.indexOf(k) >= 0;
      c.onchange = () => { const at = picks.indexOf(k); if (at >= 0) picks.splice(at, 1); else picks.push(k); picks.sort((x, y) => x - y); const b = bar.querySelector(".wb-vcombine"); if (b) { b.style.display = picks.length > 1 ? "" : "none"; b.textContent = "Combine " + picks.map((q) => wbVariants.letter(q)).join("+"); } const st = bar.querySelector(".wb-vstage-ticked"); if (st) { st.style.display = picks.length > 1 ? "" : "none"; st.textContent = "Stage " + picks.length + " ticked"; } };
      l.append(c, document.createTextNode(" " + wbVariants.letter(k)));
      row.appendChild(l);
    });
    el.appendChild(row);
    const bar = document.createElement("div");
    bar.className = "wb-msg-actions wb-vactions";
    const mk = (label, title, fn, cls) => { const b = document.createElement("button"); b.type = "button"; b.textContent = label; b.title = title; b.onclick = fn; if (cls) b.className = cls; bar.appendChild(b); return b; };
    if (m.chosen === v.n) {
      mk("✓ Used", "This is the answer the chat continues from", null);
      // the take still has questions written as plain text: they can be answered with taps
      const pr = !askWaiting(m) && root.wbAsk && root.wbAsk.fromProse ? root.wbAsk.fromProse(v.content || "") : null;
      const from = "take " + wbVariants.letter(vs.indexOf(v)) + (wbVariants.generic(v.label) ? "" : " (“" + v.label + "”)");
      if (pr) mk("Answer these", "Answer the questions in this take with taps", () => { m._prose = { ask: pr.ask, from }; render(); });
      mk("Continue from this take…", "Write what should happen next, starting from this take", () => { const input = $("wb-chat-input"); if (input) { input.value = "Continuing from " + from + ": "; input.focus(); input.setSelectionRange(input.value.length, input.value.length); } });
    } else mk(v.draft ? "Use this (and stage it)" : "Use this", "Make this take the answer: the chat continues from it, and its scripts run", () => useVariant(m, v.n));
    // (WB-20) takes that are entities: stage one, the ticked ones, a mix, or an edited one — always as GM-only drafts you review
    const extra = v.draft ? takeButtons(m, vs, v, picks, bar, mk, el) : [];
    if (readable.length > 1) mk(m.cmp ? "Close compare" : "Compare", "Put two takes side by side and mark the words that differ", () => { if (m.cmp) m.cmp = null; else { const ok = vs.map((x, k) => k).filter((k) => vs[k].state !== "error" && vs[k].content); const two = picks.filter((k) => ok.indexOf(k) >= 0); const a = two.length >= 2 ? two[0] : (ok.indexOf(active) >= 0 ? active : ok[0]); const b = two.length >= 2 ? two[1] : ok.find((k) => k !== a); m.cmp = { a, b }; } m.editing = 0; render(); }, "wb-vcompare");
    if (!v.draft && v.state !== "error" && v.content && m.chosen !== v.n && !m.cmp) mk(m.editing === v.n ? "Cancel edit" : "Edit…", "Change the wording of this take before you use it", () => { m.editing = m.editing === v.n ? 0 : v.n; m.editText = null; render(); }, "wb-vedit");
    mk("Regenerate this one", "Write this tab again with a different take (the others stay)", () => regenVariant(m, v.n, v.label));
    const combine = mk("Combine…", "Send the ticked takes back as one new question: keep the best of each", () => { if (!busy) ask(wbVariants.combineText(vs, picks), { variants: 1 }); }, "wb-vcombine");
    combine.style.display = picks.length > 1 ? "" : "none";
    combine.textContent = "Combine " + picks.map((k) => wbVariants.letter(k)).join("+");
    mk("More like this", "Ask for three more takes in the spirit of this one", () => { if (!busy) ask(wbVariants.moreLikeText(v), { variants: 3 }); });
    el.appendChild(bar);
    extra.forEach((x) => el.appendChild(x));
    return el;
  }
  const TAKE_FIELDS = [["name", "Name"], ["summary", "Summary"], ["body", "Description"], ["tags", "Tags"], ["secrets", "GM-only notes"]];
  const takeText = (d, k) => Array.isArray(d && d[k]) ? d[k].join(", ") : String((d && d[k]) || "");
  async function stageTakes(m, tail, body, holder) {
    holder.textContent = "Staging…";
    const r = await json("POST", API(pid, "/turns/" + m.turn + "/variants/" + tail), body);
    if (!r.ok || !r.data || !(r.data.staged || []).length) { holder.textContent = "⚠ " + ((r.data && ((r.data.errors || [])[0] || r.data.detail)) || "Could not stage it"); return; }
    holder.innerHTML = md(r.data.staged.map((x) => "[[draft:" + x.id + "|" + String(x.name).replace(/[|\]\[]/g, " ") + "|" + String(x.kind).replace(/[|\]\[]/g, " ") + "|" + (x.flag || "") + "]]").join("\n"));
    m._stagedHtml = holder.innerHTML;
  }
  function takeButtons(m, vs, v, picks, bar, mk, el) {
    const holder = document.createElement("div");
    holder.className = "wb-take-staged";
    holder.setAttribute("role", "status");
    if (m._stagedHtml) holder.innerHTML = m._stagedHtml;
    mk("Stage this", "Make a draft of this take (GM-only; you review it before it becomes an entity)", () => stageTakes(m, "stage", { picks: [v.n] }, holder), "wb-vstage");
    const ticked = mk("Stage ticked", "Make a separate draft of every ticked take", () => stageTakes(m, "stage", { picks: picks.map((k) => (vs[k] || {}).n).filter(Boolean) }, holder), "wb-vstage-ticked");
    ticked.style.display = picks.length > 1 ? "" : "none";
    ticked.textContent = "Stage " + picks.length + " ticked";
    const panel = document.createElement("div");
    panel.className = "wb-take-panel";
    panel.hidden = true;
    const done = vs.filter((x) => x.draft);
    mk("Mix…", "Build one draft from the best field of each take", () => {
      if (!panel.hidden && panel.dataset.mode === "mix") { panel.hidden = true; panel.dataset.mode = ""; return; }
      panel.hidden = false; panel.dataset.mode = "mix";
      panel.innerHTML = "";
      const grid = document.createElement("div"); grid.className = "wb-mix-grid";
      TAKE_FIELDS.forEach(([f, label]) => {
        if (!done.some((x) => takeText(x.draft, f))) return;
        const fs = document.createElement("fieldset"); fs.className = "wb-mix-field";
        const lg = document.createElement("legend"); lg.textContent = label; fs.appendChild(lg);
        done.forEach((x, k) => {
          const l = document.createElement("label"); l.title = takeText(x.draft, f).slice(0, 400);
          const r = document.createElement("input"); r.type = "radio"; r.name = "mix-" + m.turn + "-" + f; r.value = x.n; if (k === 0) r.checked = true;
          const sp = document.createElement("span"); sp.textContent = " " + wbVariants.letter(vs.indexOf(x)) + ": " + (takeText(x.draft, f).slice(0, 70) || "—");
          l.append(r, sp); fs.appendChild(l);
        });
        grid.appendChild(fs);
      });
      panel.appendChild(grid);
      const go = document.createElement("button"); go.type = "button"; go.textContent = "Stage the mix";
      go.onclick = () => { const fields = {}; TAKE_FIELDS.forEach(([f]) => { const c = panel.querySelector('input[name="mix-' + m.turn + "-" + f + '"]:checked'); if (c) fields[f] = Number(c.value); }); stageTakes(m, "mix", { fields }, holder); };
      panel.appendChild(go);
    }, "wb-vmix");
    mk("Edit, then stage…", "Change the name, summary or description of this take before staging it", () => {
      if (!panel.hidden && panel.dataset.mode === "edit") { panel.hidden = true; panel.dataset.mode = ""; return; }
      panel.hidden = false; panel.dataset.mode = "edit"; panel.innerHTML = "";
      const inputs = {};
      TAKE_FIELDS.forEach(([f, label]) => {
        const l = document.createElement("label"); l.className = "wb-edit-field"; l.append(document.createTextNode(label));
        const t = f === "name" || f === "tags" ? document.createElement("input") : document.createElement("textarea");
        t.value = takeText(v.draft, f); if (t.rows !== undefined && f !== "name" && f !== "tags") t.rows = f === "body" ? 6 : 3; t.name = "edit-" + f;
        l.appendChild(t); panel.appendChild(l); inputs[f] = t;
        // (WB-21) ✨ alternatives for the name and the summary
        if (root.wbSuggest && (f === "name" || f === "summary")) {
          const sg = root.wbSuggest.attach(pid, f, t, () => ({ name: inputs.name && inputs.name.value, summary: inputs.summary && inputs.summary.value, body: inputs.body && inputs.body.value }), () => (v.draft && v.draft.kind) || "");
          l.insertBefore(sg.button, t); panel.appendChild(sg.row);
        }
      });
      const go = document.createElement("button"); go.type = "button"; go.textContent = "Stage the edited take";
      go.onclick = () => { const e = {}; TAKE_FIELDS.forEach(([f]) => { const val = inputs[f].value.trim(); if (val === takeText(v.draft, f)) return; e[f] = f === "tags" ? val.split(",").map((x) => x.trim()).filter(Boolean) : val; }); stageTakes(m, "stage", { picks: [v.n], edits: { [v.n]: e } }, holder); };
      panel.appendChild(go);
    }, "wb-vedit");
    return [panel, holder];
  }
  // (WB-25) the compare view: two takes, the words only one has marked, columns on a desktop and swipeable panels on a phone
  function compareView(m, vs, active) {
    const c = m.cmp;
    const readable = vs.map((x, k) => k).filter((k) => vs[k].state !== "error" && vs[k].content);
    if (readable.indexOf(c.a) < 0) c.a = readable[0];
    if (readable.indexOf(c.b) < 0 || c.b === c.a) c.b = readable.find((k) => k !== c.a);
    const wrapEl = document.createElement("div");
    wrapEl.className = "wb-vcmp-wrap";
    const pick = document.createElement("div");
    pick.className = "wb-vcmp-pick";
    [["a", "Left"], ["b", "Right"]].forEach(([key, label]) => {
      const l = document.createElement("label");
      l.append(document.createTextNode(label + " "));
      const sel = document.createElement("select");
      sel.setAttribute("aria-label", label + " take");
      readable.forEach((k) => { const o = document.createElement("option"); o.value = String(k); o.textContent = wbVariants.tabLabel(vs[k], k, m.chosen); if (k === c[key]) o.selected = true; sel.appendChild(o); });
      sel.onchange = () => { c[key] = Number(sel.value); if (c.a === c.b) c[key === "a" ? "b" : "a"] = readable.find((k) => k !== c[key]); render(); };
      l.appendChild(sel);
      pick.appendChild(l);
    });
    wrapEl.appendChild(pick);
    const d = wbVariants.compareHtml(vs[c.a].content, vs[c.b].content);
    const note = document.createElement("div");
    note.className = "wb-vcmp-note";
    note.setAttribute("role", "status");
    note.textContent = d.same ? "These two read the same." : "Struck-through words are only in the left take, underlined words only in the right." + (d.cut ? " Only the first part of each take is compared." : "");
    wrapEl.appendChild(note);
    const sw = document.createElement("div");
    sw.className = "wb-vcmp-swipe";
    sw.textContent = "Swipe sideways to see the other take →";
    wrapEl.appendChild(sw);
    const cols = document.createElement("div");
    cols.className = "wb-vcmp";
    cols.setAttribute("role", "group");
    cols.setAttribute("aria-label", "Two takes side by side");
    cols.tabIndex = 0;
    [["a", d.a], ["b", d.b]].forEach(([key, html]) => {
      const col = document.createElement("div");
      col.className = "wb-vcmp-col";
      const h = document.createElement("div");
      h.className = "wb-vcmp-head";
      h.textContent = wbVariants.tabLabel(vs[c[key]], c[key], m.chosen);
      const body = document.createElement("div");
      body.className = "wb-vcmp-body";
      body.innerHTML = html;
      col.append(h, body);
      cols.appendChild(col);
    });
    wrapEl.appendChild(cols);
    return wrapEl;
  }
  // (WB-25) edit the wording of a take, then use it: the server keeps the edit as the take's text
  function editView(m, v) {
    const wrapEl = document.createElement("div");
    wrapEl.className = "wb-vedit-wrap";
    const ta = document.createElement("textarea");
    ta.className = "wb-input wb-vedit-text";
    ta.rows = 10;
    ta.value = m.editText != null ? m.editText : (v.content || "");
    ta.setAttribute("aria-label", "Edit this take");
    ta.oninput = () => { m.editText = ta.value; count.textContent = ta.value.length + " characters"; };
    const count = document.createElement("div");
    count.className = "wb-vedit-count";
    count.textContent = ta.value.length + " characters";
    const bar = document.createElement("div");
    bar.className = "wb-vedit-actions";
    const use = document.createElement("button");
    use.type = "button"; use.textContent = "Use edited"; use.className = "wb-vedit-use";
    use.title = "Make this edited text the answer: the chat continues from it, and its blocks run";
    use.onclick = () => { m.editText = ta.value; useVariant(m, v.n, ta.value); };
    const cancel = document.createElement("button");
    cancel.type = "button"; cancel.textContent = "Cancel";
    cancel.onclick = () => { m.editing = 0; m.editText = null; render(); };
    bar.append(use, cancel);
    wrapEl.append(ta, count, bar);
    return wrapEl;
  }
  async function useVariant(m, n, edited) {
    const r = await json("POST", API(pid, "/turns/" + m.turn + "/choose"), edited == null ? { n } : { n, content: edited });
    if (!r.ok) { say(r.status === 409 ? "The answers are still being written." : ((r.data && r.data.detail) || "The server refused.")); return false; }
    const at = messages.indexOf(m);
    if (at >= 0) {
      // stay on the take that was just used (the saved message does not know which tab was open)
      const tab = ((r.data.message && r.data.message.variants) || []).findIndex((x) => x.n === n);
      messages[at] = Object.assign({ citations: [] }, r.data.message, { role: "assistant", tab: tab >= 0 ? tab : 0 });
    }
    render();
    return true;
  }
  async function regenVariant(m, n, label) {
    // (WB-25) with a hint preset chosen, the rewritten take is told its own hint (take 2 = the second hint)
    const hs = root.wbVariants && $("wb-hints-pick") ? root.wbVariants.hintsFor($("wb-hints-pick").value, 4) : [];
    const r = await json("POST", API(pid, "/turns/" + m.turn + "/variants/" + n + "/regenerate"), hs[n - 1] ? { hint: hs[n - 1] } : {});
    if (!r.ok) { say((r.data && r.data.detail) || "The server refused the rewrite."); return; }
    m.regen = n;
    render();
    for (let k = 0; k < 600; k++) {
      await sleep(1000);
      const p = await json("GET", API(pid, "/turns/" + r.data.turn_id) + "?from=0");
      if (!p.ok || (p.data.status && p.data.status !== "running")) break;
    }
    m.regen = 0;
    const cid = chatId;
    if (cid) await open(cid);   // the rewritten tab comes back with the chat
    // and it is the tab shown, so the GM sees what was written (a reloaded message opens on the first tab)
    const back = chatId === cid ? messages.find((x) => x.turn === m.turn) : null;
    const at = back ? (back.variants || []).findIndex((x) => x.n === n) : -1;
    if (at >= 0) { back.tab = at; render(); }
  }
  function render(keepScroll) {
    const log = $("wb-chat-log");
    log.replaceChildren();
    if (!messages.length) {
      const hint = document.createElement("div");
      hint.className = "wb-chat-empty";
      hint.textContent = "Start with the task in front of you. The Workbench will use this project's sources and keep proposed world changes in review.";
      const chips = document.createElement("div"); chips.className = "wb-starters";
      [
        { title: "Understand the world", text: "Ask a cited question, compare what the world says, or find a loose thread.", prompt: "Summarize what is established about the main factions, what each wants, and where the sources disagree." },
        { title: "Create or edit an entry", text: "Start a guided entity draft with questions, ideas, preview, and safe review.", panel: "entities" },
        { title: "Prepare the next session", text: "Turn open quests, factions, and recent events into a focused prep list.", prompt: "What should I prepare for the next session, given the open quests and what happened most recently?" },
      ].forEach((item) => {
        const b = document.createElement("button"); b.type = "button"; b.className = "wb-starter";
        const title = document.createElement("strong"); title.textContent = item.title;
        const text = document.createElement("small"); text.textContent = item.text;
        b.append(title, text);
        b.onclick = () => {
          if (busy) return;
          if (item.panel && root.showProjectWorkbenchPanel) root.showProjectWorkbenchPanel(item.panel);
          else ask(item.prompt);
        };
        chips.appendChild(b);
      });
      hint.appendChild(chips);
      log.appendChild(hint);
    }
    if (chatMeta.start > 0 && root.wbCompact) {
      const more = document.createElement("div"); more.className = "wb-load-earlier";
      const b = document.createElement("button"); b.type = "button"; b.id = "wb-load-earlier"; b.textContent = root.wbCompact.loadEarlierLabel(chatMeta);
      b.onclick = () => loadEarlier(b);
      const sh = document.createElement("span"); sh.className = "wb-sub"; sh.textContent = root.wbCompact.shownLine(chatMeta, messages.length);
      more.append(b, sh); log.appendChild(more);
    }
    messages.forEach((m, i) => log.appendChild(bubble(m, i)));
    if (!keepScroll) log.scrollTop = log.scrollHeight;
    hydratePreviews(log);
    initPutUi();
    if (root.wbPutUi) root.wbPutUi.decorate(log);
  }
  // (WB-41) a structured description shows as the entity page will render it (the server's renderer, names linked); "Show markdown" swaps to the raw text Copy copies
  let pasteRaw = false;
  function showPasteView(block, raw) {
    const prev = block.querySelector(".wb-paste-preview"), txt = block.querySelector(".wb-paste-text"), b = block.querySelector('.wb-paste-btn[data-paste="view"]');
    if (!prev || !txt) return;
    const ready = prev.dataset.ready === "1";
    prev.hidden = raw || !ready; txt.hidden = !raw && ready;
    if (b) { b.textContent = raw ? "Show preview" : "Show markdown"; b.setAttribute("aria-pressed", raw ? "true" : "false"); }
  }
  function hydratePreviews(scope) {
    if (!root.wbPaste || !root.wbPaste.preview || !pid) return;
    scope.querySelectorAll(".wb-paste-md").forEach((block) => {
      const txt = block.querySelector(".wb-paste-text"), prev = block.querySelector(".wb-paste-preview");
      if (!txt || !prev) return;
      root.wbPaste.preview(txt.textContent, (t) => json("POST", API(pid, "/render-md"), { text: t }).then((r) => (r.ok ? r.data.html : null))).then((html) => {
        if (!html || !block.isConnected) return;
        prev.innerHTML = html; prev.dataset.ready = "1";
        showPasteView(block, pasteRaw);
      });
    });
  }

  // ── (WB-46) long chats: earlier messages, summaries, Compact now, Undo ──
  async function loadEarlier(btn) {
    if (!chatId || chatMeta.start <= 0) return;
    btn.disabled = true; btn.textContent = "Loading…";
    const log = $("wb-chat-log"), before = log.scrollHeight - log.scrollTop;
    const r = await json("GET", API(pid, "/chats/" + chatId + root.wbCompact.pageQuery(chatMeta.start)));
    if (!r.ok) { btn.disabled = false; btn.textContent = "Could not load earlier messages — try again"; return; }
    const older = (r.data.messages || []).map((m) => Object.assign({ citations: [] }, m));
    const got = root.wbCompact.prepend(messages, older, r.data);
    messages = got.messages; chatMeta.start = got.start; chatMeta.total = r.data.total;
    render(true);
    log.scrollTop = log.scrollHeight - before;   // the reader stays on the message they were reading
  }
  function syncCompactButtons() {
    const u = $("wb-chat-undo-compact"), c = $("wb-chat-compact");
    if (c) c.disabled = !chatId || busy;
    if (u) u.disabled = !chatId || busy || !chatMeta.summaries;
  }
  async function compactNow() {
    if (!chatId || busy) return;
    const btn = $("wb-chat-compact"); btn.disabled = true; const old = btn.textContent; btn.textContent = "Compacting earlier messages…"; say("Compacting earlier messages…");
    let r = null;
    try { r = await json("POST", API(pid, "/chats/" + chatId + "/summarise"), { window: await windowTokens() }); } catch (_) { r = null; }
    btn.textContent = old;
    const res = root.wbCompact.compactResult(r && r.ok ? Object.assign({ ok: true }, r.data) : (r && r.data) || null);
    await open(chatId);
    say(res.text);
  }
  async function undoCompact() {
    if (!chatId || busy) return;
    const r = await json("POST", API(pid, "/chats/" + chatId + "/compact/undo"), {});
    await open(chatId);
    say(r.ok ? root.wbCompact.undoText(r.data) : (r.data && r.data.detail) || "Could not undo.");
  }
  // the summary message: its text (editable), who wrote it, and the originals under a fold
  function summaryBubble(m, i) {
    const wrap = document.createElement("div");
    wrap.className = "wb-msg wb-msg-assistant wb-msg-summary"; wrap.dataset.msg = String(i); wrap.dataset.summary = m.id || "";
    const h = document.createElement("div"); h.className = "wb-summary-title"; h.textContent = "🗜 " + root.wbCompact.summaryTitle(m); wrap.appendChild(h);
    const body = document.createElement("div"); body.className = "wb-msg-body wb-summary-text"; body.textContent = m.content; wrap.appendChild(body);
    const note = document.createElement("p"); note.className = "wb-sub wb-summary-note"; note.textContent = root.wbCompact.summaryNote(m); wrap.appendChild(note);
    const t = (s) => (root.ndI18n ? root.ndI18n.t(s) : s);
    root.wbCompact.whyLines(m, t).forEach((line) => { const p = document.createElement("p"); p.className = "wb-sub wb-summary-why"; p.setAttribute("data-i18n-skip", ""); p.textContent = line; wrap.appendChild(p); });
    const bar = document.createElement("div"); bar.className = "wb-msg-actions"; wrap.appendChild(bar);
    const edit = document.createElement("button"); edit.type = "button"; edit.textContent = "Edit summary"; bar.appendChild(edit);
    edit.onclick = () => {
      const ta = document.createElement("textarea"); ta.className = "wb-input wb-summary-edit"; ta.rows = 8; ta.maxLength = 12000; ta.value = m.content; ta.setAttribute("aria-label", "Chat summary text");
      const row = document.createElement("div"); row.className = "wb-msg-actions";
      const save = document.createElement("button"); save.type = "button"; save.textContent = "Save summary";
      const cancel = document.createElement("button"); cancel.type = "button"; cancel.textContent = "Cancel";
      const err = document.createElement("span"); err.className = "wb-sub"; err.setAttribute("role", "alert");
      row.append(save, cancel, err);
      body.replaceChildren(ta); bar.hidden = true; wrap.insertBefore(row, bar.nextSibling); ta.focus();
      cancel.onclick = () => { render(true); };
      save.onclick = async () => {
        const text = ta.value.trim(); if (!text) { err.textContent = "The summary cannot be empty."; return; }
        save.disabled = true;
        const r = await json("POST", API(pid, "/chats/" + chatId + "/summary"), { id: m.id, text });
        if (!r.ok) { save.disabled = false; err.textContent = (r.data && r.data.detail) || "Could not save the summary."; return; }
        m.content = text; m.edited = true; m.fallback = false; render(true);
      };
    };
    const fold = document.createElement("details"); fold.className = "wb-summary-fold";
    const sm = document.createElement("summary"); sm.textContent = root.wbCompact.foldLabel(m, false); fold.appendChild(sm);
    const list = document.createElement("div"); list.className = "wb-summary-archive"; fold.appendChild(list);
    let loaded = false;
    fold.addEventListener("toggle", async () => {
      sm.textContent = root.wbCompact.foldLabel(m, fold.open);
      if (!fold.open || loaded) return;
      list.textContent = "Loading…";
      const r = await json("GET", API(pid, "/chats/" + chatId + "/archive?id=" + encodeURIComponent(m.id)));
      if (!r.ok) { list.textContent = "Could not load the messages."; return; }
      loaded = true; list.replaceChildren();
      (r.data.messages || []).forEach((x) => { const d = document.createElement("div"); d.className = "wb-archived wb-msg-" + x.role; const w = document.createElement("strong"); w.textContent = x.role === "user" ? "You: " : "AI: "; const t = document.createElement("span"); t.textContent = String(x.content || "").slice(0, 3000); d.append(w, t); list.appendChild(d); });
    });
    wrap.appendChild(fold);
    return wrap;
  }
  // a star keeps a message word for word when the chat is compacted
  function starButton(m, i) {
    const b = document.createElement("button"); b.type = "button"; b.className = "wb-star";
    const sync = () => { b.textContent = m.starred ? "★" : "☆"; b.setAttribute("aria-pressed", m.starred ? "true" : "false"); b.title = m.starred ? "Starred: kept word for word when the chat is compacted (click to unstar)" : "Star: keep this message word for word when the chat is compacted"; b.setAttribute("aria-label", b.title); };
    sync();
    b.onclick = async () => {
      const on = !m.starred; b.disabled = true;
      const r = await json("POST", API(pid, "/chats/" + chatId + "/star"), { index: chatMeta.start + i, on, role: m.role, content: m.content });
      b.disabled = false;
      if (r.ok) { m.starred = on || undefined; sync(); }
    };
    return b;
  }

  // ── the saved chats of the project ──
  async function loadList(selectId, q, expectedProject, expectedSeq) {
    const requestedPid = expectedProject || pid;
    const r = await json("GET", API(requestedPid, "/chats" + (q ? "?q=" + encodeURIComponent(q) : "")));
    if (requestedPid !== pid || (expectedSeq && expectedSeq !== chatProjectSeq)) return false;
    const sel = $("wb-chat-list");
    sel.replaceChildren();
    const fresh = document.createElement("option"); fresh.value = ""; fresh.textContent = "＋ New chat"; sel.appendChild(fresh);
    ((r.data && r.data.chats) || []).forEach((c) => { const o = document.createElement("option"); o.value = c.id; o.textContent = (c.title || "Chat " + c.id) + (c.snippet ? " — " + c.snippet : ""); if (c.snippet) o.title = c.snippet; sel.appendChild(o); });
    if (q && !((r.data && r.data.chats) || []).length) { const o = document.createElement("option"); o.disabled = true; o.textContent = "No chat mentions “" + q + "”"; sel.appendChild(o); }
    const want = selectId != null ? selectId : ((r.data.chats || [])[0] || {}).id;
    sel.value = want != null ? String(want) : "";
    return want;
  }
  async function open(cid, expectedProject, expectedProjectSeq, expectedOpenSeq) {
    const requestedPid = expectedProject || pid;
    const projectSeq = expectedProjectSeq || chatProjectSeq;
    const openSeq = expectedOpenSeq || ++chatOpenSeq;
    stopFollowing(); setBusy(false); say("");
    chatId = cid || null; messages = []; chatMeta = { start: 0, total: 0, summaries: 0 };
    if (root.wbTags) { if (cid) root.wbTags.forget(); else root.wbTags.open(requestedPid, 0, []); }
    if (cid) {
      const r = await json("GET", API(requestedPid, "/chats/" + cid + (root.wbCompact ? root.wbCompact.pageQuery() : "")));
      if (requestedPid !== pid || projectSeq !== chatProjectSeq || openSeq !== chatOpenSeq) return;
      if (r.ok && root.wbTags && chatId === cid) root.wbTags.open(requestedPid, cid, r.data.primary);
      if (r.ok) { messages = (r.data.messages || []).map((m) => Object.assign({ citations: [] }, m)); chatMeta = root.wbCompact ? root.wbCompact.fresh(r.data) : chatMeta; }
    }
    render();
    syncCompactButtons();
    const run = window.wbTurn && wbTurn.running(messages);
    if (run && chatId === cid) { resume(run); return; }
    // a question left waiting when the chat was closed is waiting still: say it out loud for the reader
    const last = messages[messages.length - 1];
    if (last && last.role === "assistant" && askWaiting(last)) {
      const n = (last.ask.questions || []).length;
      announce("The AI has " + n + (n === 1 ? " question" : " questions") + " for you.");
    } else announce("");
  }

  // ── asking ──
  function project() { return (typeof _wbProject !== "undefined" && _wbProject) || {}; }
  // evidence null: the template the server fills with the passages it finds ({{EVIDENCE}})
  function systemPrompt(evidence) {
    const p = project(), ins = p.instructions || {};
    const world = (typeof WB_WORLD !== "undefined" && WB_WORLD) || "the campaign world";
    let s = "You are the World Workbench assistant for the game master of " + world + ", a tabletop role-playing campaign. Answer from the EVIDENCE passages below and from what the GM tells you in the conversation. " +
      "Cite the passages you use as [S1], [S2] (their numbers). If the evidence does not cover something, say so plainly and do not invent canon. " +
      "Everything here is GM-side material: if the GM asks for something for the players, keep hidden information out of it. Be concise and practical; use short paragraphs, lists, or a Markdown table when comparing things.";
    const brief = [["Role", ins.role], ["Goal", ins.goal], ["Scope", ins.scope], ["Style", ins.style]].filter((x) => x[1]).map((x) => x[0] + ": " + x[1]).join("\n");
    if (brief) s += "\n\nProject brief:\n" + brief;
    if (p.notes) s += "\n\nProject notes:\n" + String(p.notes).slice(0, 1500);
    s += "\n\nEVIDENCE for the latest question:\n" + (evidence === null ? "{{EVIDENCE}}" : evidence.length ? evidence.map((c) => "[" + c.id + "] " + c.title + (c.kind ? " (" + c.kind + ")" : "") + ":\n" + c.excerpt).join("\n\n") : "(nothing in the sources matched this question)");
    // Low: a model without reasoning of its own is asked to do some in the open (a <think> block, shown apart and not kept in the answer); Medium and High have their
    // own thinking passes (below). (SM-13) The server takes out what a turn contradicts (PAGE_CANON, PAGE_CITE, PAGE_THINK in turn.rs): change them together
    if (typeof wbThink === "function" && wbThinkTier(wbThink()) === "low" && !(typeof _wbNative !== "undefined" && _wbNative)) s += "\n\nMethod: before you answer, work through the question step by step inside <think>...</think>: what the evidence says, whether each claim you are about to make is supported by it, what is unknown. Then give only the finished answer after the closing tag.";
    return s;
  }
  function setBusy(on) {
    busy = on;
    const b = $("wb-chat-send");
    b.textContent = on ? "Stop ■" : "Send";
    b.classList.toggle("wb-stopping", on);
    $("wb-chat-input").disabled = false;
    syncCompactButtons();
  }
  async function send() {
    if (busy) { cancelTurn(); return; }
    const input = $("wb-chat-input");
    let text = input.value.trim();
    if (!pid) return;
    if (attach && attach.hasPending()) { const n = $("wb-chat-note"); if (n) n.textContent = "Wait for the upload to finish…"; return; }
    if (!text && !(attach && attach.hasAny())) return;
    if (!text) text = "Look at what I attached and tell me what matters for this world.";
    input.value = "";
    try { if (window.ndComposer) ndComposer.clear(localStorage, draftKey()); } catch (e) { /* optional */ }
    if (!(attach && attach.hasAny()) && await putShortcut(text)) return;
    return ask(text);
  }
  // the last answer again: it is dropped and its question asked anew (the sources may have changed since)
  async function regenerate(language) {
    const i = messages.length - 1;
    if (i < 1 || messages[i].role !== "assistant" || messages[i - 1].role !== "user") return;
    return ask("", { regenerate: true, output_language: language });
  }
  // the window the model really runs with (Studio's own value when it reports one), asked at most once a minute
  let winCache = { at: 0, tokens: 0 };
  async function windowTokens() {
    if (Date.now() - winCache.at < 60000) return winCache.tokens;
    let t = 0;
    try { const r = await fetch("/api/ai/context-info", { credentials: "same-origin" }); const d = r.ok ? await r.json() : {}; t = Number(d.studio_window) || 0; } catch (e) { /* the fixed behaviour */ }
    winCache = { at: Date.now(), tokens: t };
    return t;
  }

  // ── a turn runs on the server (docs/WORKBENCH_BACKGROUND.md) ──
  // The page submits the question and then only follows it: the server looks up the passages, does the Deep read and the thinking passes, writes the answer
  // and saves the chat, with or without this page open. Closing the tab, locking the phone or losing the network does not stop it.
  const sleep = (ms) => new Promise((res) => setTimeout(res, ms));
  let follower = null, mine = null, stopAsked = false, turnNow = null, lastNote = "";
  function stopFollowing() { if (follower) follower.stop(); follower = null; mine = null; turnNow = null; stopAsked = false; }
  function say(t) { lastNote = t || ""; const n = $("wb-chat-note"); if (n) n.textContent = lastNote; }
  function holderOf(msg) { const log = $("wb-chat-log"); return msg === messages[messages.length - 1] && log.lastChild ? log.lastChild.querySelector(".wb-msg-body") : null; }
  let paintAt = 0;
  function paint(msg, force) {
    const now = Date.now();
    if (!force && now - paintAt < 80) return;
    paintAt = now;
    const h = holderOf(msg), log = $("wb-chat-log");
    if (!h) return;
    // a half-written nd-ask block is never shown as JSON: the text before it, then a waiting line
    const st = root.wbAsk ? wbAsk.streamState(msg.content) : { before: msg.content, open: false };
    // takes the model writes inline (`::: variant`) become tabs as they close: no raw markup on the screen
    const live = !msg._srv && root.wbVariants ? wbVariants.splitInline(st.before) : null;
    if (live && live.variants.length) {
      const closed = live.variants.filter((v) => v.closed), open = live.variants.find((v) => !v.closed);
      msg.variants = closed.map((v, k) => ({ n: k + 1, label: v.label, content: v.body, state: "done", source: "inline" }));
      msg.variant_at = closed.length + (open ? 1 : 0);
      msg.writingText = open ? open.body : null;
      msg._live = { intro: [live.intro, live.outro].filter(Boolean).join("\n\n") };
      const key = closed.length + ":" + (open ? 1 : 0);
      if (msg._vkey !== key) { msg._vkey = key; render(); return; }
      const panel = log.lastChild && log.lastChild.querySelector(".wb-vpanel");
      if (panel && open) panel.innerHTML = md(open.body, msg.citations);
      return;
    }
    h.innerHTML = st.before ? md(st.before, msg.citations) : (st.open ? '<div class="wb-ask-pending" role="status">The AI is preparing questions…</div>' : '<span class="wb-dots"><span></span><span></span><span></span></span>');
    log.scrollTop = log.scrollHeight;
  }
  // the turn is over (finished, failed, stopped, interrupted): the saved answer replaces the one being written
  function finished(d) {
    const cid = chatId;
    const m = d.message;
    if (m && messages.length) {
      messages[messages.length - 1] = Object.assign({ citations: [] }, m, { role: "assistant", content: m.content || "" });
    } else if (messages.length && messages[messages.length - 1].state === "running") {
      messages.pop();   // stopped before anything was written
    }
    stopFollowing();
    setBusy(false);
    say("");
    render();
    // the server condensed older messages while this answer was written: show the chat as it now is
    if (cid && m && m.compacted) open(cid);
    if (d.status === "done" && typeof wbNotify === "function") wbNotify("Your answer is ready.");
    if (d.status === "waiting" && m && m.ask) {
      const n = (m.ask.questions || []).length;
      announce("The AI has " + n + (n === 1 ? " question" : " questions") + " for you.");
      if (typeof wbNotify === "function") wbNotify("The AI has a question for you.");
      focusAsk();
    } else if (m && !m.ask) announce("");
    if (cid) loadList(cid);
  }
  // "Skip" while the pictures of an entry are looked at
  function skipLook(tid) {
    const b = $("wb-skip-look");
    if (!b) return;
    b.hidden = !tid;
    b.disabled = false;
    b.onclick = () => { b.disabled = true; json("POST", API(pid, "/turns/" + tid + "/skip-look"), {}).catch(() => { b.disabled = false; }); };
  }
  // what this question was answered with (the server records it), so a remembered choice is never applied unseen
  function usedLine(u) {
    const t = (s) => (root.ndI18n ? root.ndI18n.t(s) : s);
    const ASK = { never: "no questions", when_needed: "asks when needed", creation: "asks before creating", assume: "assumes and lists it" };
    const LORE = { lore: "stick to my lore", gaps: "fill gaps", inventive: "inventive", wild: "wild" };
    const parts = [t("Think") + ": " + (u.think === "off" ? t("Off") : u.think)];
    if (ASK[u.ask_mode]) parts.push(t(u.ask_first ? "asks first" : ASK[u.ask_mode]));
    if (u.creativity) parts.push(t("Lore") + ": " + t(LORE[u.creativity] || u.creativity));
    if (u.format) parts.push(t("Layout") + ": " + t(u.format));
    if (u.words) parts.push(u.words + " " + t("words"));
    if (u.deep) parts.push(t("deep read"));
    if (u.web) parts.push(t("web"));
    if (u.remembered) parts.push(t("remembered choices") + ": " + u.remembered);
    const p = document.createElement("div"); p.className = "wb-used"; p.setAttribute("data-i18n-skip", "");
    p.textContent = t("Used") + ": " + parts.join(" · ");
    return p;
  }
  // what the answer claims without a source, and every source it was given (the server works both out)
  const SEEN_BY = { players: "players see it", some: "named players only", gm: "GM only", mixed: "has hidden parts", web: "web page", project: "project file" };
  function sourceNotes(m) {
    const say = (s, v) => { let out = root.ndI18n ? root.ndI18n.t(s) : s; Object.keys(v || {}).forEach((k) => { out = out.split("{" + k + "}").join(v[k]); }); return out; };
    const nodes = [], c = m.evidence_check;
    if (c) {
      const box = document.createElement("div"); box.className = "wb-evidence-check"; box.setAttribute("role", "note"); box.setAttribute("data-i18n-skip", "");
      const line = (text, title) => { const p = document.createElement("p"); p.textContent = "⚠ " + text; if (title) p.title = title; box.appendChild(p); };
      if (c.no_sources) line(say("Nothing in your sources was read for this answer. Treat its facts as unchecked."));
      if (c.cites_none) line(say("This answer cites none of the passages read. Treat its facts as unchecked."));
      if (c.uncited_count) line(say("Statements that name a source but cite none: {n}.", { n: c.uncited_count }), (c.uncited || []).join("\n"));
      if ((c.unknown || []).length) line(say("Labels that match no source: {list}.", { list: c.unknown.join(", ") }));
      if ((c.generated || []).length) line(say("Cites text the AI wrote earlier, which is not your world's own: {list}.", { list: c.generated.join(", ") }));
      nodes.push(box);
    }
    if ((m.ledger || []).length) {
      const d = document.createElement("details"); d.className = "wb-sources"; d.setAttribute("data-i18n-skip", "");
      const sm = document.createElement("summary"); sm.textContent = say("All sources read ({n})", { n: m.ledger.length }); d.appendChild(sm);
      const ul = document.createElement("ul");
      m.ledger.forEach((s) => {
        const li = document.createElement("li");
        const a = document.createElement(s.url ? "a" : "span");
        a.textContent = "[" + (s.ids || []).join(", ") + "] " + s.title;
        if (s.url) { a.href = s.url; a.target = "_blank"; a.rel = "noopener"; }
        const read = (m.citations || []).find((x) => (s.ids || []).indexOf(x.id) >= 0);
        const meta = document.createElement("span"); meta.className = "wb-source-meta";
        meta.textContent = " · " + s.kind + (SEEN_BY[s.visibility] ? " · " + say(SEEN_BY[s.visibility]) : "");
        li.append(a, meta);
        if (read && read.excerpt) { const q = document.createElement("blockquote"); q.textContent = String(read.excerpt).slice(0, 400); li.appendChild(q); }
        ul.appendChild(li);
      });
      d.appendChild(ul); nodes.push(d);
    }
    return nodes;
  }
  function followTurn(tid) {
    const msg = messages[messages.length - 1];
    mine = msg; turnNow = tid;
    const mk = wbTurn.follow({
      url: (st) => wbTurn.query(API(pid, "/turns/" + tid), st),
      fetchJson: async (u) => { const r = await fetch(u, { credentials: "same-origin", cache: "no-store" }); const d = await r.json().catch(() => ({})); return { ok: r.ok, status: r.status, data: d }; },
      onUpdate: (st, d) => {
        if (mine !== msg) return;
        msg.content = st.text;
        if (Array.isArray(d.citations)) msg.citations = d.citations;
        if (Array.isArray(d.variants)) { msg.variants = d.variants; msg._srv = d.variants.length > 0; }
        if (d.variant_at != null) msg.variant_at = d.variant_at;
        if (typeof d.notes === "string") msg.notes = d.notes;
        if (d.note != null) say(d.note);
        skipLook(d.phase === "looking" ? tid : 0);
        paint(msg, false);
      },
      onDone: (d) => { if (mine === msg) { skipLook(0); finished(d); } },
      onLink: (ok) => { if (mine === msg) say(ok ? lastNote : "Reconnecting… the answer keeps being written on the server."); },
      onFatal: async (status) => {
        // the turn is gone (or this session is): what the server saved in the chat is what there is
        if (mine !== msg) return;
        const cid = chatId;
        stopFollowing(); setBusy(false);
        if (status === 401 || status === 403) { say("Sign in again: the answer is saved in this chat."); return; }
        say(""); if (cid) await open(cid);
      },
    });
    follower = mk;
    setBusy(true);
    mk.start();
    if (stopAsked) cancelTurn();
  }
  // Stop / Esc: the server stops the turn (and the call to Studio); what was written stays
  async function cancelTurn() {
    stopAsked = true;
    if (!turnNow) return;   // still being submitted: stopped as soon as it has an id
    const tid = turnNow, msg = mine;
    try {
      const r = await json("POST", API(pid, "/turns/" + tid + "/cancel"), {});
      if (r.ok && mine === msg) { finished(r.data); return; }
    } catch (e) { /* the follower keeps asking */ }
    stopAsked = false;
    say("Could not reach the server to stop it. Try again.");
  }
  // an open chat whose last answer is still being written: show it live and carry on following it
  function resume(run) {
    setBusy(true); say("Reconnecting…");
    followTurn(run.turn);
  }
  async function resumeInterruptedTurn(message) {
    if (busy || !message.turn) return;
    const resumePid = pid, resumeChat = chatId, resumeSeq = chatProjectSeq;
    const body = { client_key: "resume-" + message.turn };
    setBusy(true);
    say("Resuming from the saved partial…");
    const response = await submitPending({
      kind: "resume",
      project_id: resumePid,
      chat_id: resumeChat,
      url: API(resumePid, "/turns/" + message.turn + "/resume"),
      body,
    }, () => pid === resumePid && chatId === resumeChat && chatProjectSeq === resumeSeq,
    (attempt) => say("Reconnecting… retry " + attempt + " for the saved resume."));
    if (!response || pid !== resumePid || chatProjectSeq !== resumeSeq) return;
    if (!response.ok) { setBusy(false); say((response.data && response.data.detail) || "Could not resume the saved answer."); return; }
    const cid = response.data && response.data.chat_id;
    if (cid) await open(cid);
  }
  // how many takes this message asks for: the composer's pick, or what a button asked for ("More like this")
  function takeVariants(opts) {
    // ✨ Create has its own "Takes" (default 3): versions of the new entity
    const n = opts.variants || (createOn && $("wb-create-takes") && Number($("wb-create-takes").value)) || Number(($("wb-variants-pick") || {}).value) || 1;
    return n > 1 ? Math.min(4, n) : undefined;
  }
  // (WB-25) the "Differ by" preset as one hint per take (nothing for the default, or for a single answer)
  function presetHints(n) {
    if (!n || n < 2 || !root.wbVariants || !$("wb-hints-pick")) return undefined;
    const h = root.wbVariants.hintsFor($("wb-hints-pick").value, n);
    return h.length ? h : undefined;
  }
  // (WB-46) a chat too long to continue: a banner above the composer (never only a dim line), the typed message stays in the box
  function clearBanner() { const b = $("wb-chat-banner"); if (b) b.remove(); }
  function tooLongBanner(text) {
    clearBanner();
    const input = $("wb-chat-input");
    if (!input) return;
    const b = document.createElement("div");
    b.id = "wb-chat-banner"; b.className = "wb-banner"; b.setAttribute("role", "alert");
    const p = document.createElement("p"); p.textContent = "This chat is too long to continue as it is. Your message is still in the box."; b.appendChild(p);
    const row = document.createElement("div"); row.className = "wb-banner-actions"; b.appendChild(row);
    const mk = (label, fn) => { const x = document.createElement("button"); x.type = "button"; x.textContent = label; x.onclick = fn; row.appendChild(x); return x; };
    mk("Compact old messages and continue", async (e) => {
      const btn = e.currentTarget; btn.disabled = true; btn.textContent = "Compacting…";
      let r = null;
      try { r = await json("POST", API(pid, "/chats/" + chatId + "/compact"), {}); } catch (_) { r = null; }
      if (!r || !r.ok) { btn.disabled = false; btn.textContent = "Compact old messages and continue"; p.textContent = "Could not compact the chat. Your message is still in the box."; return; }
      clearBanner();
      await open(chatId);
      if (input && input.value === text) input.value = "";
      ask(text);
    });
    mk("Start a new chat with a summary of this one", () => {
      const recent = messages.filter((x) => x.content && x.state !== "running").slice(-8).map((x) => (x.role === "user" ? "Me: " : "AI: ") + String(x.content).replace(/\s+/g, " ").slice(0, 400));
      const summary = "Summary of my earlier chat (continue from it):\n" + recent.join("\n") + "\n\nNow: " + text;
      clearBanner();
      chatId = null; messages = []; render();
      if (input) input.value = summary;
    });
    const compose = $("wb-chat-compose");
    (compose || input).parentElement.insertBefore(b, compose || input);
  }
  function pendingSubmissionKey(projectId, clientKey) {
    return root.wbTurn.pendingKey(document.body.dataset.userId, projectId, clientKey);
  }
  async function submitPending(record, stillCurrent, retrying) {
    const key = pendingSubmissionKey(record.project_id, record.body.client_key);
    root.wbTurn.savePending(localStorage, key, record);
    let attempt = 0;
    for (;;) {
      if (stillCurrent && !stillCurrent()) return null;
      let response = null;
      try { response = await json("POST", record.url, record.body); } catch (_) { response = null; }
      if (stillCurrent && !stillCurrent()) return null;
      if (response && !wbTurn.transient(response.status)) {
        root.wbTurn.clearPending(localStorage, key, record.body.client_key);
        return response;
      }
      attempt++;
      if (retrying) retrying(attempt);
      await sleep(wbTurn.delay(attempt));
    }
  }
  async function recoverPendingSubmission(projectId, projectSeq) {
    const current = () => pid === projectId && chatProjectSeq === projectSeq;
    const pending = root.wbTurn.pendingList(localStorage, document.body.dataset.userId, projectId);
    for (const entry of pending) {
      if (!current()) return;
      const record = entry.value;
      const response = await submitPending(record, current, (n) => { if (current()) say("Reconnecting… retry " + n + " for the saved " + (record.kind === "answer" ? "answers" : "message") + "."); });
      if (!response || !current()) return;
      if (response.ok) {
        const cid = response.data && response.data.chat_id;
        if (cid) await open(cid);
        say("Recovered the saved " + (record.kind === "answer" ? "answers" : "message") + ".");
        continue;
      }
      if (record.chat_id) await open(record.chat_id);
      if (record.kind === "turn") {
        const input = $("wb-chat-input");
        if (input && !input.value) input.value = record.body.text || "";
      }
      say((response.data && response.data.detail) || "The saved submission could not be resumed. Your text is still in the composer draft.");
    }
  }
  async function ask(text, opts) {
    opts = opts || {};
    const requestedPid = pid, requestedChat = chatId, requestedProjectSeq = chatProjectSeq, requestedOpenSeq = chatOpenSeq;
    const requestStillCurrent = () => pid === requestedPid && chatId === requestedChat && chatProjectSeq === requestedProjectSeq && chatOpenSeq === requestedOpenSeq;
    const regen = !!opts.regenerate;
    const atts = regen || !attach ? [] : attach.take();
    if (regen) messages.pop();   // the old answer; the question stays
    else {
      // (WB-29) a new message drops any question card that was still open (the server does the same): grey it out now, it can never be answered later
      messages.forEach((x) => { if (x.role === "assistant" && askWaiting(x)) { x.state = "superseded"; if (x.ask) x.ask.status = "superseded"; } });
    }
    if (!regen) messages.push(atts.length ? { role: "user", content: text, attachments: atts } : { role: "user", content: text });
    const live = { role: "assistant", content: "", citations: [], think: wbThink(), state: "running" };
    messages.push(live);
    render();
    stopAsked = false; turnNow = null; mine = live;
    setBusy(true);
    say("Sending…");
    const tier = wbThinkTier(wbThink());
    const tokenWindow = await windowTokens();
    if (!requestStillCurrent()) return;
    const body = {
      client_key: "t" + Date.now().toString(36) + Math.random().toString(36).slice(2, 10),
      chat_id: requestedChat || undefined, text: regen ? undefined : text, regenerate: regen, attachments: atts.length ? atts : undefined,
      think: wbThink(), tier, native: typeof _wbNative !== "undefined" && !!_wbNative, extra_passes: typeof wbExtraPasses === "function" && wbExtraPasses(),
      preserve: wbPreserve(), deep: !!($("wb-deep") && $("wb-deep").checked), add_files_to_sources: !!($("wb-add-files") && $("wb-add-files").checked), window: tokenWindow, system_template: systemPrompt(null),
      ask_first: !!askFirst,
      primary: root.wbTags ? root.wbTags.ids() : undefined,
      look: (!regen && root.wbPictures && root.wbPictures.once()) || undefined,
      image_mode: imageMode || undefined,
      image_model: root.wbImage ? root.wbImage.choice() : undefined,
      paste_ready: pasteReady || undefined,
      // the language: this message's choice, else the project's (which the server holds); continuing keeps the language of the answer continued
      output_language: opts.output_language || (!regen && root.ndWbLanguage && root.ndWbLanguage.once()) || undefined,
      continue_of: opts.continue_of || undefined,
      create: createOn || undefined,
      web: !!(webOn && root.wbWeb && root.wbWeb.enabled()), web_lang: (webOn && root.ndI18n && root.ndI18n.lang) || undefined,
      create_kind: (createOn && $("wb-create-kind") && $("wb-create-kind").value) || undefined,
      // (WB-41/42) how the entity text is laid out, how much the AI may add, and how long it should be
      paste_format: copts.format, paste_kind: (pasteReady && copts.kind) || undefined, light: copts.light, creativity: copts.creativity, length_words: (pasteReady || createOn) ? copts.length_words : undefined,
      variants: takeVariants(opts),
      variant_hints: opts.variant_hints || presetHints(takeVariants(opts)),
    };
    // submitted (again, with the same key, when the connection drops: the server starts it only once)
    const r = await submitPending({
      kind: "turn",
      project_id: requestedPid,
      chat_id: requestedChat,
      url: API(requestedPid, "/turns"),
      body,
    }, () => requestStillCurrent() && mine === live, (attempt) => say("Connection lost… retry " + attempt + ". The message is saved locally."));
    if (!r || mine !== live) return;
    if (!r || !r.ok) {
      // not submitted: the question goes back into the box (a regenerate: the chat as the server has it)
      const why = r ? ((r.data && r.data.detail) || "The server refused the question (" + r.status + ").") : "Could not reach the server. Your question is back in the box.";
      stopFollowing(); setBusy(false);
      if (regen || (r && r.status === 409)) { if (!regen) { const input = $("wb-chat-input"); if (input && !input.value) input.value = text; } if (chatId) await open(chatId); else render(); }
      else { messages.splice(messages.length - 2); render(); const input = $("wb-chat-input"); if (input && !input.value) input.value = text; }
      say(why);
      if (r && r.status === 413) tooLongBanner(text);
      return;
    }
    clearBanner();
    if (!regen && root.ndWbLanguage) root.ndWbLanguage.spent();
    if (!regen && root.wbPictures) root.wbPictures.spent();
    chatId = r.data.chat_id;
    if (root.wbTags) root.wbTags.chat(chatId);
    loadList(chatId);
    followTurn(r.data.turn_id);
  }

  // ── wiring ──
  // an unsent question survives a reload (this browser only), per user and project
  function draftKey() { return root.ndComposer && typeof document !== "undefined" ? root.ndComposer.key("wb", document.body.dataset.userId, pid) : ""; }
  root.wbChatLoad = async function (projectId, wantedChat) {
    const projectSeq = ++chatProjectSeq, openSeq = ++chatOpenSeq;
    pid = projectId; chatId = null; wantedChat = wantedChat || null; messages = [];
    stopFollowing();
    try {
      const box = $("wb-chat-input");
      if (pid && box && !box.value && root.ndComposer) box.value = root.ndComposer.read(localStorage, draftKey());
    } catch (e) { /* optional */ }
    restoreOpts();
    if (!pid) return;
    const first = await loadList(wantedChat || undefined, "", pid, projectSeq);
    if (pid !== projectId || projectSeq !== chatProjectSeq || openSeq !== chatOpenSeq) return;
    await open(wantedChat || first, pid, projectSeq, openSeq);
    recoverPendingSubmission(projectId, projectSeq);
  };
  // ── the composer's options stay as the GM set them (WB-42) ──
  // They used to be one-message-only toggles reset after every send. Now they are state: saved in this browser at once and in the project's settings (so they come
  // back on reload, in another chat and on another device), and only "Reset options" puts them back.
  // what "Make several" and "Make drafts from this" take from the composer: the tagged entries, how much to add and how long (only while ✨ Create or entity
  // text is on, as for a message), "Look at pictures" and the model size
  function makingWith() {
    const on = copts.create || copts.paste;
    return { primary: root.wbTags ? root.wbTags.ids() : undefined, creativity: on ? copts.creativity : undefined, length_words: (on && copts.length_words) || undefined,
      look: (root.wbPictures && root.wbPictures.once()) || undefined, light: copts.light !== "auto" ? copts.light : undefined };
  }
  // which model makes entries, as the project's settings say
  let writers = null;
  const O = () => root.wbOptions;
  let copts = { paste: false, ask_first: false, create: false, format: "structured", kind: "", creativity: "gaps", length_words: 0, length_mode: "auto", variants: 1, takes: 3, hints: "", light: "auto", image_mode: false, image_model: "auto", web: false };
  const press = (id, on) => { const b = $(id); if (b) b.setAttribute("aria-pressed", on ? "true" : "false"); };
  function setPaste(on) { pasteReady = !!on; copts.paste = pasteReady; press("wb-paste-ready", pasteReady); }
  let imageMode = false;
  function setImageMode(on) { imageMode = !!on; copts.image_mode = imageMode; press("wb-image-mode", imageMode); }
  let webOn = false;
  function setWeb(on) { webOn = !!on; copts.web = webOn; press("wb-web-mode", webOn); }
  function setAskFirst(on) { askFirst = !!on; copts.ask_first = askFirst; press("wb-ask-first", askFirst); }
  function setCreate(on) {
    createOn = !!on; copts.create = createOn; press("wb-create", createOn);
    const cw = $("wb-create-kind-wrap"); if (cw) cw.hidden = !createOn;
    const tw = $("wb-create-takes-wrap"); if (tw) tw.hidden = !createOn;
    const bo = $("wb-batch-open");
    if (bo) { bo.hidden = !createOn; if (!createOn) { bo.setAttribute("aria-expanded", "false"); const bm = $("wb-batch-mount"); if (bm) { bm.replaceChildren(); bm.hidden = true; } } }
    syncHintsNow();
  }
  function syncHintsNow() { const w = $("wb-hints-wrap"); if (!w) return; const n = (createOn && $("wb-create-takes") && Number($("wb-create-takes").value)) || Number(($("wb-variants-pick") || {}).value) || 1; w.hidden = n < 2; }
  const setVal = (id, v) => { const e = $(id); if (e) e.value = String(v); };
  // state -> the page
  function applyOpts(state) {
    copts = O().normalize(state);
    setPaste(copts.paste); setAskFirst(copts.ask_first); setCreate(copts.create); setImageMode(copts.image_mode); setWeb(copts.web);
    if (root.wbImage) root.wbImage.setChoice(copts.image_model);
    setVal("wb-paste-format", copts.format); setVal("wb-paste-kind", copts.kind); setVal("wb-creativity", copts.creativity);
    setVal("wb-length", O().presetOf(copts.length_words)); setVal("wb-length-words", copts.length_words || ""); setVal("wb-length-mode", copts.length_mode);
    setVal("wb-variants-pick", copts.variants); setVal("wb-create-takes", copts.takes); setVal("wb-hints-pick", copts.hints); setVal("wb-light", copts.light);
    syncHintsNow(); syncLengthUi();
    // the ✨ Create kind select keeps its own value
  }
  // the page -> state
  function readOpts() {
    const v = (id, d) => { const e = $(id); return e ? e.value : d; };
    const sel = v("wb-length", "0");
    copts = O().normalize({ paste: pasteReady, ask_first: askFirst, create: createOn, format: v("wb-paste-format", "structured"), kind: v("wb-paste-kind", ""), creativity: v("wb-creativity", "gaps"),
      length_words: sel === "custom" ? v("wb-length-words", 0) : sel, length_mode: v("wb-length-mode", "auto"), variants: v("wb-variants-pick", 1), takes: v("wb-create-takes", 3), hints: v("wb-hints-pick", ""), light: v("wb-light", "auto"), web: webOn, image_mode: imageMode, image_model: root.wbImage ? root.wbImage.choice() : "auto" });
    return copts;
  }
  let saveTimer = null;
  function persistOpts() {
    const st = readOpts();
    syncLengthUi();
    try { localStorage.setItem(O().storageKey(document.body.dataset.userId, pid), JSON.stringify(st)); } catch (e) { /* optional */ }
    clearTimeout(saveTimer);
    saveTimer = setTimeout(() => { if (pid) json("POST", API(pid, "/wb-settings"), { composer: st }).catch(() => {}); }, 500);
  }
  // restore for this project: this browser's copy at once, then the project's saved one (it wins when there is one)
  async function restoreOpts() {
    let local = null;
    try { local = JSON.parse(localStorage.getItem(O().storageKey(document.body.dataset.userId, pid)) || "null"); } catch (e) { local = null; }
    applyOpts(local);
    if (!pid) return;
    const myPid = pid;
    try {
      const r = await json("GET", API(pid, "/wb-settings"));
      if (r && r.ok && myPid === pid) writers = r.data && r.data.writers;
      if (r && r.ok && myPid === pid && root.ndWbLanguage) root.ndWbLanguage.load(r.data && r.data.settings && r.data.settings.output_language);
      if (r && r.ok && myPid === pid && root.wbPictures) root.wbPictures.load(r.data && r.data.settings && r.data.settings.look_pictures);
      if (r && r.ok && myPid === pid && !saveTimer) applyOpts(O().choose(r.data && r.data.settings && r.data.settings.composer, local));
    } catch (e) { /* the browser copy stands */ }
  }
  // (TH-14) a theme file in an answer (```nd-theme): "Preview as theme" sends it to the server's import check as this person's draft; nothing goes live
  function themeBar(m) {
    const theme = root.wbPaste && root.wbPaste.themeBlock ? root.wbPaste.themeBlock(m.content) : "";
    const world = typeof WB_WORLD_ID === "number" ? WB_WORLD_ID : 0;
    if (!theme || !world) return null;
    const bar = document.createElement("div"); bar.className = "wb-length-bar wb-theme-bar";
    const b = document.createElement("button"); b.type = "button"; b.className = "wb-paste-btn"; b.textContent = "Preview as theme";
    const out = document.createElement("span"); out.setAttribute("role", "status");
    b.onclick = async () => {
      b.disabled = true; out.textContent = "Checking…";
      const form = new FormData(); form.append("text", theme);
      let ok = false, detail = "The server did not answer.";
      try {
        const r = await fetch("/worlds/" + world + "/theme/draft/import", { method: "POST", credentials: "same-origin", headers: { Accept: "application/json" }, body: form });
        const d = await r.json().catch(() => ({}));
        ok = r.ok && !!d.ok; detail = d.detail || (r.status === 403 ? "Only the site GM or the world's owner may change the theme." : "That did not work.");
      } catch (e) { /* offline */ }
      out.textContent = detail + " ";
      if (ok) { const a = document.createElement("a"); a.href = "/worlds/" + world + "/theme"; a.textContent = "Open the theme page"; out.appendChild(a); }
      b.disabled = false;
    };
    bar.append(b, out);
    return bar;
  }
  // (language.rs) the answer came out in another language than the one asked for, even after the second try
  function driftBar(m, last) {
    const say2 = (s, v) => { let out = root.ndI18n ? root.ndI18n.t(s) : s; Object.keys(v).forEach((k) => { out = out.split("{" + k + "}").join(v[k]); }); return out; };
    const bar = document.createElement("div"); bar.className = "wb-length-bar wb-lang-drift"; bar.setAttribute("role", "status"); bar.setAttribute("data-i18n-skip", "");
    const text = document.createElement("span"); text.textContent = say2("This came out in {got}.", { got: m.drift.got });
    bar.appendChild(text);
    if (last) {
      const b = document.createElement("button"); b.type = "button"; b.className = "wb-paste-btn"; b.textContent = say2("Rewrite in {want}", { want: m.drift.want });
      b.onclick = () => { if (!busy) regenerate(m.drift.code); };
      bar.appendChild(b);
    }
    return bar;
  }
  // (WB-42) after an entity-text answer: a cut-off one can be continued; one far from the target length can be redone shorter or longer
  function lengthBar(m) {
    const O2 = root.wbOptions, text = String(m.content || "");
    if (!O2 || !/```nd-text/.test(text)) return null;
    const cut = O2.truncated(text) || m.finish === "length";
    const blocks = text.split(/^\s*```nd-text[^\n]*\n/m).slice(1).map((b) => b.split(/^\s*```\s*$/m)[0]);
    const words = blocks.reduce((n, b) => n + O2.wordCount(b), 0);
    const target = copts.length_words, state = target ? O2.lengthCheck(target, blocks.join("\n")) : "";
    if (!cut && (!state || state === "ok")) return null;
    // (WB-46) an answer that is a set of questions has no length to judge, and "Longer" makes no sense for it
    if (!cut && (m.ask || (root.wbAsk && root.wbAsk.looksLikeQuestions && root.wbAsk.looksLikeQuestions(text)))) return null;
    const bar = document.createElement("div"); bar.className = "wb-length-bar"; bar.setAttribute("role", "status"); bar.setAttribute("aria-live", "polite");
    const t = document.createElement("span");
    t.textContent = cut ? "The answer was cut off before the end." : (state === "short" ? "About " + words + " words, shorter than the " + target + " you asked for." : "About " + words + " words, longer than the " + target + " you asked for.");
    bar.appendChild(t);
    const mk = (label, title, fn) => { const b = document.createElement("button"); b.type = "button"; b.className = "wb-paste-btn"; b.textContent = label; b.title = title; b.onclick = () => { if (!busy) fn(); }; bar.appendChild(b); };
    if (cut) mk("Continue writing", "Ask the model to carry on from where it stopped", () => ask("Continue writing from exactly where you stopped. Keep the same format and the same nd-text block style; do not repeat what you already wrote.", { continue_of: m.turn }));
    if (target && state === "long") mk("Shorter", "Write it again at about 60% of the target", () => { setLen(Math.round(target * 0.6)); regenerate(); });
    if (target && (state === "short" || cut)) mk("Longer", "Write it again at about 160% of the target", () => { setLen(Math.round(target * 1.6)); regenerate(); });
    return bar;
  }
  function setLen(n) {
    const v = Math.max(O().MIN_WORDS, Math.min(O().MAX_WORDS, n));
    copts.length_words = v; setVal("wb-length", O().presetOf(v)); setVal("wb-length-words", v);
    persistOpts();
  }
  // the length controls: the number box, the estimate line, the mode choice, the job button
  let estTimer = null, lastEst = null;
  function syncLengthUi() {
    const words = copts.length_words, sel = $("wb-length");
    const lw = $("wb-length-words-wrap"); if (lw) lw.hidden = !(sel && sel.value === "custom");
    const mw = $("wb-length-mode-wrap"); if (mw) mw.hidden = words < 600;
    const st = $("wb-opts-state"); if (st) { const n = O().changed(copts).length; st.textContent = n ? "(" + n + " set)" : ""; }
    const est = $("wb-length-est");
    clearTimeout(estTimer);
    if (!est) return;
    if (!words || !pid) { est.textContent = ""; lastEst = null; const lb = $("wb-long-start"); if (lb) lb.hidden = true; return; }
    estTimer = setTimeout(async () => {
      const r = await json("POST", API(pid, "/length-estimate"), { words, text: ($("wb-chat-input") || {}).value || "", window: await windowTokens(), think: wbThink() }).catch(() => null);
      if (!r || !r.ok || copts.length_words !== words) return;
      lastEst = r.data;
      est.textContent = O().estimateText(r.data.estimate, r.data.russian, copts.length_mode);
      const useSections = copts.length_mode === "sections" || (copts.length_mode === "auto" && r.data.estimate.recommended === "sections");
      const lb = $("wb-long-start"); if (lb) lb.hidden = !useSections;
    }, 250);
  }
  function wireOpts() {
    ["wb-paste-format", "wb-paste-kind", "wb-creativity", "wb-length", "wb-length-words", "wb-length-mode", "wb-variants-pick", "wb-create-takes", "wb-hints-pick", "wb-light", "wb-image-model"].forEach((id) => {
      const e = $(id); if (!e) return;
      e.addEventListener("change", () => {
        if (id === "wb-length") { const lw = $("wb-length-words"); if (e.value !== "custom" && lw) lw.value = e.value === "0" ? "" : e.value; }
        persistOpts();
      });
    });
    const lw = $("wb-length-words"); if (lw) lw.addEventListener("input", () => persistOpts());
    const rs = $("wb-options-reset");
    if (rs) rs.onclick = () => {
      applyOpts(null);
      try { localStorage.removeItem(O().storageKey(document.body.dataset.userId, pid)); } catch (e) { /* optional */ }
      clearTimeout(saveTimer); saveTimer = null;
      if (pid) json("POST", API(pid, "/wb-settings"), { composer: null }).catch(() => {});
      say("Options are back to their defaults.");
    };
    const lb = $("wb-long-start");
    if (lb) lb.onclick = async () => {
      lb.disabled = true;
      let ready = true;
      try {
        if (root.wbLoadPanel) await root.wbLoadPanel('long');
      } catch (_) { ready = false; }
      finally { lb.disabled = false; }
      if (ready && root.wbLong) root.wbLong.mount($("wb-long-mount"), pid, { words: copts.length_words, text: ($("wb-chat-input") || {}).value || "", kind: copts.kind, creativity: copts.creativity, russian: !!(lastEst && lastEst.russian), estimate: lastEst && lastEst.estimate });
    };
  }
  let attach = null;
  function init() {
    const input = $("wb-chat-input");
    if (!input) return;
    if (root.ndWbLanguage) root.ndWbLanguage.init((value) => {
      if (pid) json("POST", API(pid, "/wb-settings"), { output_language: value }).then((r) => { if (r && !r.ok) say((r.data && r.data.detail) || "Could not save the settings"); }).catch(() => {});
    });
    if (root.wbPictures) root.wbPictures.init((value) => {
      if (pid) json("POST", API(pid, "/wb-settings"), { look_pictures: value }).then((r) => { if (r && !r.ok) say((r.data && r.data.detail) || "Could not save the settings"); }).catch(() => {});
    });
    // pictures, audio (transcribed by Studio) and documents: the same attachments the AI chat takes
    if (typeof ndAiAttachments === "function") {
      attach = ndAiAttachments($("wb-chat-attach-list"), null, null);
      $("wb-chat-attach").onclick = () => $("wb-chat-file").click();
      $("wb-chat-file").onchange = (e) => { attach.addFiles(e.target.files); e.target.value = ""; };
      input.addEventListener("paste", (e) => { const fs = Array.from((e.clipboardData && e.clipboardData.files) || []); if (fs.length) { e.preventDefault(); attach.addFiles(fs); } });
      const comp = $("wb-chat-compose");
      ["dragenter", "dragover"].forEach((t) => comp.addEventListener(t, (e) => { if (e.dataTransfer && Array.from(e.dataTransfer.types || []).includes("Files")) { e.preventDefault(); comp.classList.add("wb-drop"); } }));
      ["dragleave", "drop"].forEach((t) => comp.addEventListener(t, () => comp.classList.remove("wb-drop")));
      comp.addEventListener("drop", (e) => { const fs = Array.from((e.dataTransfer && e.dataTransfer.files) || []); if (fs.length) { e.preventDefault(); attach.addFiles(fs); } });
    }
    if (root.ndDictation && $("wb-chat-mic")) root.ndDictation.attach(input, $("wb-chat-mic"), { onError: (m) => { const n = $("wb-chat-note"); if (n) n.textContent = m; } });
    $("wb-chat-send").onclick = send;
    // (WB-25) what the takes should differ by: shown when more than one take is asked for
    const syncHints = () => { const w = $("wb-hints-wrap"); if (!w) return; const n = (createOn && $("wb-create-takes") && Number($("wb-create-takes").value)) || Number(($("wb-variants-pick") || {}).value) || 1; w.hidden = n < 2; };
    ["wb-variants-pick", "wb-create-takes"].forEach((id) => { const e = $(id); if (e) e.addEventListener("change", syncHints); });
    syncHints();
    const createBtn = $("wb-create");
    if (createBtn) createBtn.onclick = () => { setCreate(!createOn); persistOpts(); };
    // (WB-24) "Make several…": a batch job from one brief
    const batchBtn = $("wb-batch-open");
    if (batchBtn && root.wbBatch) batchBtn.onclick = () => {
      const m = $("wb-batch-mount");
      if (!m) return;
      if (!m.hidden) { m.replaceChildren(); m.hidden = true; batchBtn.setAttribute("aria-expanded", "false"); return; }
      root.wbBatch.mount(m, pid, { brief: ($("wb-chat-input") || {}).value || "", kind: ($("wb-create-kind") || {}).value || "", composer: makingWith });
      batchBtn.setAttribute("aria-expanded", "true");
    };
    const pasteBtn = $("wb-paste-ready");
    if (pasteBtn) pasteBtn.onclick = () => { setPaste(!pasteReady); persistOpts(); };
    const logBox = $("wb-chat-log");
    if (logBox && !logBox.dataset.paste) { logBox.dataset.paste = "1"; logBox.addEventListener("click", pasteClick); logBox.addEventListener("click", draftClick); }
    const askFirstBtn = $("wb-ask-first");
    if (askFirstBtn) askFirstBtn.onclick = () => { setAskFirst(!askFirst); persistOpts(); };
    wireOpts();
    const webBtn = $("wb-web-mode");
    if (webBtn) webBtn.onclick = () => { setWeb(!webOn); persistOpts(); };
    // the switch is there only while the Web feature is on
    if (root.wbWeb && !webWired) {
      webWired = true;
      const showWeb = (on) => { const b = $("wb-web-mode"); if (b) b.hidden = !on; const a = $("project-agent-web-wrap"); if (a) a.hidden = !on; };
      root.wbWeb.onChange(showWeb); showWeb(root.wbWeb.enabled());
    }
    const imageBtn = $("wb-image-mode");
    if (imageBtn) imageBtn.onclick = () => { setImageMode(!imageMode); persistOpts(); };
    input.addEventListener("keydown", (e) => {
      if (e.key === "Escape" && busy) { e.preventDefault(); cancelTurn(); return; }
      if (e.key === "ArrowUp" && !input.value && !e.shiftKey && !e.altKey && !e.ctrlKey && !e.metaKey && root.ndComposer) {
        const last = root.ndComposer.lastUser(messages);
        if (last) { e.preventDefault(); input.value = last; input.setSelectionRange(last.length, last.length); }
        return;
      }
      if (e.key === "Enter" && !e.shiftKey && !e.isComposing) { e.preventDefault(); send(); }
    });
    let draftTimer = null;
    input.addEventListener("input", () => {
      clearTimeout(draftTimer);
      draftTimer = setTimeout(() => { try { if (root.ndComposer) root.ndComposer.save(localStorage, draftKey(), input.value); } catch (e) { /* optional */ } }, 400);
    });
    let searchTimer = null;
    $("wb-chat-search").oninput = (e) => {
      clearTimeout(searchTimer);
      const q = e.target.value.trim();
      searchTimer = setTimeout(async () => { const cur = chatId; const loaded = await loadList(q ? undefined : cur, q); if (loaded === false) return; if (q) { const first = $("wb-chat-list").value; if (first) await open(+first); } }, 250);
    };
    $("wb-chat-list").onchange = (e) => open(e.target.value ? +e.target.value : null);
    $("wb-chat-rename").onclick = async () => {
      if (!chatId) return;
      const cur = ($("wb-chat-list").selectedOptions[0] || {}).textContent || "";
      const t = (prompt("Name for this chat?", cur) || "").trim();
      if (!t) return;
      await json("POST", API(pid, "/chats"), { id: chatId, title: t });
      await loadList(chatId);
    };
    $("wb-chat-download").onclick = () => {
      if (!messages.length || typeof wbDownload !== "function") return;
      const title = ($("wb-chat-list").selectedOptions[0] || {}).textContent || "Chat";
      wbDownload(title, "# " + title + "\n\n" + messages.map((m) => (m.role === "user" ? "**You:** " : "**Assistant:** ") + m.content + (m.citations && m.citations.length && m.role === "assistant" ? "\n\n_Evidence: " + m.citations.filter((c) => new RegExp("\\b" + c.id + "\\b").test(m.content)).map((c) => "[" + c.id + "] " + c.title).join("; ") + "_" : "")).join("\n\n---\n\n") + "\n");
    };
    $("wb-chat-new").onclick = () => { $("wb-chat-list").value = ""; open(null); input.focus(); };
    if ($("wb-chat-compact")) { $("wb-chat-compact").onclick = compactNow; $("wb-chat-undo-compact").onclick = undoCompact; }
    $("wb-chat-delete").onclick = async () => {
      if (!chatId || !confirm("Delete this chat?")) return;
      await json("POST", API(pid, "/chats/" + chatId + "/delete"), {});
      const next = await loadList();
      if (next === false) return;
      await open(next);
    };
  }
  // the tab came back, the phone woke, the network returned: ask the server now instead of waiting out the retry delay
  if (typeof document !== "undefined") {
    const kick = () => { if (follower) follower.kick(); };
    document.addEventListener("visibilitychange", () => { if (!document.hidden) kick(); });
    window.addEventListener("online", kick);
    window.addEventListener("pageshow", kick);
    window.addEventListener("focus", kick);
  }
  if (typeof document !== "undefined") { if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", init); else init(); }
})(typeof window !== "undefined" ? window : globalThis);
