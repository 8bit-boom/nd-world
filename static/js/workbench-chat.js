"use strict";
// The Workbench's Chat tab: talk to the AI about the project's world. Every message first looks up the best-matching passages of the project's sources
// (POST /api/ai/projects/{id}/evidence: the built-in world groups and the sources you added), sends them with your question as numbered evidence, and
// the answer cites them as [S1], [S2] ... (hover a citation to read the passage; click it to open the page). Chats are kept per project on the server.
(function (root) {
  const $ = (id) => document.getElementById(id);
  const API = (pid, path) => "/api/ai/projects/" + pid + path;
  const HISTORY = 14;          // how many earlier messages go with each question
  let pid = null, chatId = null, messages = [], controller = null, busy = false;

  // ── a small, safe Markdown → HTML (everything is escaped first) ──
  const esc = (s) => String(s).replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;").replace(/"/g, "&quot;");
  function inline(t, cites) {
    let h = esc(t);
    h = h.replace(/`([^`\n]+)`/g, "<code>$1</code>");
    h = h.replace(/\*\*([^*\n]+)\*\*/g, "<strong>$1</strong>").replace(/(^|[^*])\*([^*\n]+)\*/g, "$1<em>$2</em>");
    h = h.replace(/\[([^\]\n]+)\]\((https?:\/\/[^)\s]+|\/[^)\s]*)\)/g, (m, a, u) => '<a href="' + u + '" target="_blank" rel="noopener">' + a + "</a>");
    // [S1] / [S2, S3] citations
    h = h.replace(/\[((?:S\d+)(?:\s*,\s*S\d+)*)\]/g, (m, list) => list.split(/\s*,\s*/).map((id) => {
      const c = (cites || []).find((x) => x.id === id);
      return '<a class="wb-cite" data-cite="' + id + '"' + (c && c.url ? ' href="' + esc(c.url) + '" target="_blank" rel="noopener"' : "") + (c ? ' title="' + esc((c.title || "") + (c.excerpt ? ": " + c.excerpt.slice(0, 280) : "")) + '"' : "") + ">" + id + "</a>";
    }).join(""));
    return h;
  }
  function md(text, cites) {
    const lines = String(text).replace(/\r/g, "").split("\n");
    const out = [];
    let list = null, code = null, para = [];
    const flushPara = () => { if (para.length) { out.push("<p>" + inline(para.join(" "), cites) + "</p>"); para = []; } };
    const flushList = () => { if (list) { out.push("<" + list.t + ">" + list.items.map((i) => "<li>" + inline(i, cites) + "</li>").join("") + "</" + list.t + ">"); list = null; } };
    for (const line of lines) {
      if (code) { if (/^```/.test(line)) { out.push("<pre><code>" + esc(code.join("\n")) + "</code></pre>"); code = null; } else code.push(line); continue; }
      if (/^```/.test(line)) { flushPara(); flushList(); code = []; continue; }
      let m;
      if ((m = /^(#{1,4})\s+(.*)$/.exec(line))) { flushPara(); flushList(); out.push("<h" + (m[1].length + 2) + ">" + inline(m[2], cites) + "</h" + (m[1].length + 2) + ">"); continue; }
      if ((m = /^\s*[-*•]\s+(.*)$/.exec(line))) { flushPara(); if (!list || list.t !== "ul") { flushList(); list = { t: "ul", items: [] }; } list.items.push(m[1]); continue; }
      if ((m = /^\s*\d+[.)]\s+(.*)$/.exec(line))) { flushPara(); if (!list || list.t !== "ol") { flushList(); list = { t: "ol", items: [] }; } list.items.push(m[1]); continue; }
      if ((m = /^>\s?(.*)$/.exec(line))) { flushPara(); flushList(); out.push("<blockquote>" + inline(m[1], cites) + "</blockquote>"); continue; }
      if (!line.trim()) { flushPara(); flushList(); continue; }
      flushList(); para.push(line.trim());
    }
    if (code) out.push("<pre><code>" + esc(code.join("\n")) + "</code></pre>");
    flushPara(); flushList();
    return out.join("");
  }
  root.wbChatMarkdown = md;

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

  // ── the conversation on screen ──
  function bubble(m, i) {
    const wrap = document.createElement("div");
    wrap.className = "wb-msg wb-msg-" + m.role;
    const body = document.createElement("div");
    body.className = "wb-msg-body";
    if (m.role === "assistant") body.innerHTML = md(m.content, m.citations); else body.textContent = m.content;
    wrap.appendChild(body);
    if (m.role === "user" && m.attachments && m.attachments.length && typeof ndAiRenderAttachmentChips === "function") wrap.appendChild(ndAiRenderAttachmentChips(m.attachments));
    if (m.role === "assistant") {
      if (m.ms) {
        const meta = document.createElement("div"); meta.className = "wb-msg-meta";
        meta.textContent = (m.ms / 1000).toFixed(m.ms < 10000 ? 1 : 0) + " s" + (m.think && m.think !== "off" ? " · think: " + m.think : "") + ((m.citations || []).length ? " · " + m.citations.length + " passages read" : "");
        wrap.appendChild(meta);
      }
      if (m.notes) {
        const d = document.createElement("details"); d.className = "wb-notes";
        const sm = document.createElement("summary"); sm.textContent = "🧠 Working notes (" + (m.think || "think") + ")";
        const pre = document.createElement("div"); pre.className = "wb-notes-body"; pre.textContent = m.notes;
        d.append(sm, pre); wrap.appendChild(d);
      }
      const used = (m.citations || []).filter((c) => new RegExp("\\[[^\\]]*\\b" + c.id + "\\b").test(m.content));
      if (used.length) {
        const row = document.createElement("div");
        row.className = "wb-msg-cites";
        row.appendChild(document.createTextNode("Evidence: "));
        used.forEach((c) => {
          const a = document.createElement(c.url ? "a" : "span");
          a.className = "wb-cite"; a.textContent = "[" + c.id + "] " + c.title;
          if (c.url) { a.href = c.url; a.target = "_blank"; a.rel = "noopener"; }
          a.title = (c.excerpt || "").slice(0, 400);
          row.appendChild(a);
        });
        wrap.appendChild(row);
      }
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
      if (i === messages.length - 1) {
        mk("↻ Regenerate", "Ask the same question again", () => { if (!busy) regenerate(); });
        const lv = (typeof _wbLevels !== "undefined" ? _wbLevels : []), at = lv.indexOf(wbThink());
        if (at >= 0 && at < lv.length - 1) mk("↻ Think deeper (" + lv[at + 1] + ")", "Ask again at the next Think level up", () => { if (!busy) { wbThinkSet(lv[at + 1], true); regenerate(); } });
      }
      mk("Draft from this", "Give this to the agent as its goal, to stage drafts (entities, quests, facts ...) for you to review", () => {
        const g = $("project-agent-goal");
        if (g) g.value = "Using only what the world already says, stage drafts for what is described here (check the world first so nothing is duplicated):\n\n" + m.content.slice(0, 1500);
        if (typeof showProjectWorkbenchPanel === "function") showProjectWorkbenchPanel("agent");
      });
      wrap.appendChild(bar);
    }
    return wrap;
  }
  function render() {
    const log = $("wb-chat-log");
    log.replaceChildren();
    if (!messages.length) {
      const hint = document.createElement("div");
      hint.className = "wb-chat-empty";
      hint.textContent = "Ask anything about your world: who rules the Iron Guild? what happened in session 4? which quests mention the lighthouse? Each answer cites the passages it used.";
      const chips = document.createElement("div"); chips.className = "wb-starters";
      ["Summarize what is established about the main factions and what each wants.",
       "Which NPCs and quests are connected but have no clear next step?",
       "Find contradictions or loose threads in the lore.",
       "What should I prepare for the next session, given the open quests?"].forEach((q) => {
        const b = document.createElement("button"); b.type = "button"; b.className = "wb-starter"; b.textContent = q;
        b.onclick = () => { if (!busy) ask(q); };
        chips.appendChild(b);
      });
      hint.appendChild(chips);
      log.appendChild(hint);
    }
    messages.forEach((m, i) => log.appendChild(bubble(m, i)));
    log.scrollTop = log.scrollHeight;
  }

  // ── the saved chats of the project ──
  async function loadList(selectId, q) {
    const r = await json("GET", API(pid, "/chats" + (q ? "?q=" + encodeURIComponent(q) : "")));
    const sel = $("wb-chat-list");
    sel.replaceChildren();
    const fresh = document.createElement("option"); fresh.value = ""; fresh.textContent = "＋ New chat"; sel.appendChild(fresh);
    ((r.data && r.data.chats) || []).forEach((c) => { const o = document.createElement("option"); o.value = c.id; o.textContent = (c.title || "Chat " + c.id) + (c.snippet ? " — " + c.snippet : ""); if (c.snippet) o.title = c.snippet; sel.appendChild(o); });
    if (q && !((r.data && r.data.chats) || []).length) { const o = document.createElement("option"); o.disabled = true; o.textContent = "No chat mentions “" + q + "”"; sel.appendChild(o); }
    const want = selectId != null ? selectId : ((r.data.chats || [])[0] || {}).id;
    sel.value = want != null ? String(want) : "";
    return want;
  }
  async function open(cid) {
    chatId = cid || null; messages = [];
    if (cid) {
      const r = await json("GET", API(pid, "/chats/" + cid));
      if (r.ok) messages = (r.data.messages || []).map((m) => ({ role: m.role, content: m.content, citations: m.citations || [], notes: m.notes, think: m.think, ms: m.ms, attachments: m.attachments }));
    }
    render();
  }
  async function save() {
    const r = await json("POST", API(pid, "/chats"), { id: chatId || undefined, messages });
    if (r.ok) { chatId = r.data.id; await loadList(chatId); }
  }

  // ── asking ──
  function project() { return (typeof _wbProject !== "undefined" && _wbProject) || {}; }
  function systemPrompt(evidence) {
    const p = project(), ins = p.instructions || {};
    const world = (typeof WB_WORLD !== "undefined" && WB_WORLD) || "the campaign world";
    let s = "You are the World Workbench assistant for the game master of " + world + ", a tabletop role-playing campaign. Answer from the EVIDENCE passages below and from what the GM tells you in the conversation. " +
      "Cite the passages you use as [S1], [S2] (their numbers). If the evidence does not cover something, say so plainly and do not invent canon. " +
      "Everything here is GM-side material: if the GM asks for something for the players, keep hidden information out of it. Be concise and practical; use short paragraphs or lists.";
    const brief = [["Role", ins.role], ["Goal", ins.goal], ["Scope", ins.scope], ["Style", ins.style]].filter((x) => x[1]).map((x) => x[0] + ": " + x[1]).join("\n");
    if (brief) s += "\n\nProject brief:\n" + brief;
    if (p.notes) s += "\n\nProject notes:\n" + String(p.notes).slice(0, 1500);
    s += "\n\nEVIDENCE for the latest question:\n" + (evidence.length ? evidence.map((c) => "[" + c.id + "] " + c.title + (c.kind ? " (" + c.kind + ")" : "") + ":\n" + c.excerpt).join("\n\n") : "(nothing in the sources matched this question)");
    // Low: the model is asked to do some reasoning in the open (a <think> block, shown apart and not kept in the answer); Medium and High have their own thinking passes (below)
    if (typeof wbThink === "function" && wbThinkTier(wbThink()) === "low") s += "\n\nMethod: before you answer, work through the question step by step inside <think>...</think>: what the evidence says, whether each claim you are about to make is supported by it, what is unknown. Then give only the finished answer after the closing tag.";
    if (root.ndI18n) s += "\n\n" + root.ndI18n.aiInstruction();
    return s;
  }
  function setBusy(on) {
    busy = on;
    const b = $("wb-chat-send");
    b.textContent = on ? "Stop ■" : "Send";
    b.classList.toggle("wb-stopping", on);
    $("wb-chat-input").disabled = false;
  }
  async function send() {
    if (busy) { if (controller) controller.abort(); return; }
    const input = $("wb-chat-input");
    let text = input.value.trim();
    if (!pid) return;
    if (attach && attach.hasPending()) { const n = $("wb-chat-note"); if (n) n.textContent = "Wait for the upload to finish…"; return; }
    if (!text && !(attach && attach.hasAny())) return;
    if (!text) text = "Look at what I attached and tell me what matters for this world.";
    input.value = "";
    try { if (window.ndComposer) ndComposer.clear(localStorage, draftKey()); } catch (e) { /* optional */ }
    return ask(text);
  }
  // the last answer again: it is dropped and its question asked anew (the sources may have changed since)
  async function regenerate() {
    const i = messages.length - 1;
    if (i < 1 || messages[i].role !== "assistant" || messages[i - 1].role !== "user") return;
    const q = messages[i - 1].content;
    messages.splice(i - 1, 2);
    return ask(q);
  }
  // The thinking passes of Medium and High, done before the answer: working notes from the evidence, and (High) a review of them. Nothing is shown until they are done.
  const THINKING = "\n\nYou are in the THINKING phase: do not answer yet. Write your working notes for yourself, in short numbered points: (1) what exactly the question needs; (2) the relevant facts the evidence gives, with their [labels]; (3) what the evidence does NOT cover (unknowns, gaps); (4) contradictions, traps or things that must stay GM-only; (5) a plan for the answer (its parts, in order). Be specific. Do not write the answer itself.";
  async function collect(system, history, signal, thinkOn) {
    const res = await fetch("/api/ai/stream", { method: "POST", credentials: "same-origin", headers: { "Content-Type": "application/json" }, signal,
      body: JSON.stringify({ messages: history, system, model: "", surface: "chat", think: thinkOn !== false, effort: thinkOn === false ? "" : wbThink(), preserve_thinking: thinkOn === false ? false : wbPreserve() }) });
    if (!res.ok) throw new Error("The AI answered " + res.status);
    const reader = res.body.getReader(), dec = new TextDecoder();
    let buf = "", out = "";
    for (;;) {
      const { done, value } = await reader.read();
      if (done) break;
      buf += dec.decode(value, { stream: true });
      const parts = buf.split("\n\n"); buf = parts.pop();
      for (const part of parts) {
        if (!part.startsWith("data: ")) continue;
        let o; try { o = JSON.parse(part.slice(6)); } catch (e) { continue; }
        if (typeof o.token === "string") out += o.token;
      }
    }
    return out.trim();
  }
  // DEEP READ: when the sources are bigger than the window, read the ranked sources in further pages. Each page fits the evidence share, the model writes short cited
  // extracts of it (a quick request without thinking), and only the extracts - not the pages - go into the final answer. Costs one request per page; reads far more.
  const EXTRACT = "You are extracting facts for a game master from the passages below. List ONLY facts that help answer the question, as short bullet lines, each ending with the label of the passage it came from, like [S7]. Leave out everything irrelevant. Do not answer the question. If nothing helps, reply exactly: NONE.";
  async function deepRead(question, first, plan, tier, signal, note) {
    const pages = tier === "high" ? 8 : tier === "medium" ? 5 : 3;
    const extra = [], extracts = [];
    let offset = first.next_offset, base = (first.citations || []).length, more = first.more;
    for (let p = 0; p < pages && more; p++) {
      note.textContent = "Deep read: part " + (p + 2) + " of up to " + (pages + 1) + "…";
      const r = await json("POST", API(pid, "/evidence"), { query: question.slice(0, 600), limit: 60, max_tokens: plan.evidenceTokens, per_source: plan.perSource, offset, label_base: base });
      const cs = (r.data && r.data.citations) || [];
      if (!cs.length) break;
      const passages = cs.map((c) => "[" + c.id + "] " + c.title + (c.kind ? " (" + c.kind + ")" : "") + ":\n" + (c.excerpt || "")).join("\n\n");
      let out = "";
      try { out = await collect(EXTRACT + "\n\nQUESTION: " + question.slice(0, 800) + "\n\nPASSAGES:\n" + passages, [{ role: "user", content: "List the helpful facts." }], signal, false); } catch (e) { if (signal && signal.aborted) throw e; }
      if (out && !/^\s*NONE\b/i.test(out)) { extracts.push(out); extra.push(...cs); }
      base += cs.length; more = !!(r.data && r.data.more); offset = r.data && r.data.next_offset;
    }
    let text = extracts.join("\n");
    // the extracts stay inside their share: the newest lines are dropped last
    const cap = Math.round(plan.evidenceTokens * 0.5);
    while (root.wbBudget.estimate(text) > cap && text.includes("\n")) text = text.slice(0, text.lastIndexOf("\n"));
    const used = new Set((text.match(/\[S(\d+)\]/g) || []).map((m) => m.slice(1, -1)));
    return { text, cites: extra.filter((c) => used.has(c.id)) };
  }
  async function workingNotes(system, history, signal, note) {
    const level = wbThinkTier(wbThink());
    if (level !== "medium" && level !== "high") return "";
    // a model with its own Effort (Studio reports its levels) reasons natively: the extra written-notes requests only repeat that, unless asked for
    if (typeof _wbNative !== "undefined" && _wbNative && !(typeof wbExtraPasses === "function" && wbExtraPasses())) return "";
    note.textContent = "Thinking it through…";
    let notes = await collect(system + THINKING, history, signal);
    if (notes && level === "high") {
      note.textContent = "Checking the notes against the sources…";
      const again = history.concat([{ role: "assistant", content: notes }, { role: "user", content: "Review the working notes above against the evidence once more: correct anything the evidence does not support, add facts or risks you missed, and tighten the plan. Reply with the corrected working notes only." }]);
      const reviewed = await collect(system + THINKING, again, signal);
      if (reviewed) notes = reviewed;
    }
    return notes;
  }
  const EVIDENCE_BY_LEVEL = { off: 6, low: 8, medium: 12, high: 16 };
  // the window the model really runs with (Studio's own value when it reports one), asked at most once a minute
  let winCache = { at: 0, tokens: 0 };
  async function windowTokens() {
    if (Date.now() - winCache.at < 60000) return winCache.tokens;
    let t = 0;
    try { const r = await fetch("/api/ai/context-info", { credentials: "same-origin" }); const d = r.ok ? await r.json() : {}; t = Number(d.studio_window) || 0; } catch (e) { /* the fixed behaviour */ }
    winCache = { at: Date.now(), tokens: t };
    return t;
  }
  async function ask(text) {
    const atts = attach ? attach.take() : [];
    messages.push(atts.length ? { role: "user", content: text, attachments: atts } : { role: "user", content: text });
    const live = { role: "assistant", content: "", citations: [], think: wbThink() };
    messages.push(live);
    render();
    const log = $("wb-chat-log");
    const holder = log.lastChild.querySelector(".wb-msg-body");
    holder.innerHTML = '<span class="wb-dots"><span></span><span></span><span></span></span>';
    controller = new AbortController();
    const startedAt = Date.now();
    setBusy(true);
    const note = $("wb-chat-note"); note.textContent = "Looking through the sources…";
    let streamError = "";
    try {
      // the passages for this question (and the one before it: a follow-up like "and his brother?" has no names)
      // (what was attached counts too: a transcript or a document says what to look for in the sources)
      const prevUser = messages.filter((m) => m.role === "user").slice(-2).map((m) => m.content + " " + (m.attachments || []).map((a) => a.name + " " + String(a.text || "").slice(0, 240)).join(" ")).join(" ");
      const tier = wbThinkTier(wbThink());
      const plan = root.wbBudget ? root.wbBudget.plan(await windowTokens(), tier) : { dynamic: false };
      // a known window: as many passages as fit its share of it (not a fixed 6-16); otherwise the old counts
      const ev = await json("POST", API(pid, "/evidence"), plan.dynamic
        ? { query: prevUser.slice(0, 600), limit: 60, max_tokens: plan.evidenceTokens, per_source: plan.perSource }
        : { query: prevUser.slice(0, 600), limit: EVIDENCE_BY_LEVEL[tier] || 8 });
      const cites = ((ev.data && ev.data.citations) || []).map((c) => ({ id: c.id, title: c.title, kind: c.kind, ref: c.ref, excerpt: c.excerpt || "", url: urlFor(c) }));
      live.citations = cites;
      note.textContent = cites.length ? "Read " + cites.length + " passage" + (cites.length === 1 ? "" : "s") + ". Writing…" : "Nothing in the sources matched. Writing…";
      const fmt = (n) => n >= 1000 ? (Math.round(n / 100) / 10) + "k" : String(n);
      // pictures and transcripts travel with the last few messages only (they are big)
      // the newest turns that fit the history share of the window; older ones are condensed into a few lines instead of vanishing
      const earlier = messages.slice(0, -1);
      const fit = plan.dynamic ? root.wbBudget.fitHistory(earlier, plan.historyTokens) : { kept: earlier.slice(-HISTORY), digest: "" };
      const upto = fit.kept;
      const history = upto.map((m, i) => (m.attachments && m.attachments.length && i >= upto.length - 3) ? { role: m.role, content: m.content, attachments: m.attachments } : { role: m.role, content: m.content });
      let system = systemPrompt(cites);
      if (plan.dynamic && root.wbBudget && ev.data && ev.data.more && $("wb-deep") && $("wb-deep").checked) {
        const deep = await deepRead(text, ev.data, plan, tier, controller.signal, note);
        if (deep.text) { system += "\n\nFURTHER FINDINGS FROM A DEEPER READ OF THE SOURCES (condensed from passages that did not fit above; cite their [S#] labels):\n" + deep.text; cites.push(...deep.cites); live.citations = cites; }
      }
      if (plan.dynamic && root.wbBudget) {
        const used = root.wbBudget.estimate(system) + fit.kept.reduce((n, m) => n + root.wbBudget.estimate(m.content), 0);
        live.context = { used, window: plan.window };
        note.textContent += "  (≈" + fmt(used) + " of " + fmt(plan.window) + " tokens in use" + (fit.dropped ? ", " + fit.dropped + " older messages condensed" : "") + ")";
      }
      if (fit.digest) system += "\n\nEARLIER IN THIS CONVERSATION (condensed; the newest turns follow in full):\n" + fit.digest;
      const notes = await workingNotes(system, history, controller.signal, note);
      if (notes) { live.notes = notes; system += "\n\nYOUR WORKING NOTES (your own analysis of this question; use what is sound and drop anything the evidence does not support):\n" + notes; note.textContent = "Writing…"; }
      const res = await fetch("/api/ai/stream", {
        method: "POST", credentials: "same-origin", headers: { "Content-Type": "application/json" }, signal: controller.signal,
        body: JSON.stringify({ messages: history, system, model: "", surface: "chat", think: wbThink() !== "off", effort: wbThink(), preserve_thinking: wbPreserve() }),
      });
      if (!res.ok) throw new Error("The AI answered " + res.status);
      const reader = res.body.getReader(), dec = new TextDecoder();
      let buf = "", last = 0;
      const paint = (force) => {
        const now = Date.now();
        if (!force && now - last < 80) return;
        last = now;
        holder.innerHTML = md(live.content, cites);
        log.scrollTop = log.scrollHeight;
      };
      for (;;) {
        const { done, value } = await reader.read();
        if (done) break;
        buf += dec.decode(value, { stream: true });
        const parts = buf.split("\n\n");
        buf = parts.pop();
        for (const part of parts) {
          if (!part.startsWith("data: ")) continue;
          const payload = part.slice(6);
          if (payload === "[DONE]") continue;
          let o; try { o = JSON.parse(payload); } catch (e) { continue; }
          if (typeof o.error === "string") streamError = o.error;
          else if (typeof o.note === "string") note.textContent = o.note;   // "continuing automatically", "reading part 3 of 7"
          else if (typeof o.token === "string") { live.content += o.token; paint(false); }
        }
      }
      paint(true);
    } catch (e) {
      if (e.name !== "AbortError") streamError = e.message;
    }
    live.ms = Date.now() - startedAt;
    controller = null;
    setBusy(false);
    note.textContent = "";
    if (typeof wbNotify === "function") wbNotify("Your answer is ready.");
    if (streamError) {
      const h = window.ndStudioHint && window.ndStudioHint.hint(streamError);
      live.content += (live.content ? "\n\n" : "") + "⚠ " + streamError + (h ? " — [" + h.label + "](" + h.href + ")" : "");
    }
    if (!live.content) { messages.pop(); }
    render();
    if (messages.length) save();
  }

  // ── wiring ──
  // an unsent question survives a reload (this browser only), per user and project
  function draftKey() { return root.ndComposer && typeof document !== "undefined" ? root.ndComposer.key("wb", document.body.dataset.userId, pid) : ""; }
  root.wbChatLoad = async function (projectId) {
    pid = projectId; chatId = null; messages = [];
    if (controller) controller.abort();
    try {
      const box = $("wb-chat-input");
      if (pid && box && !box.value && root.ndComposer) box.value = root.ndComposer.read(localStorage, draftKey());
    } catch (e) { /* optional */ }
    if (!pid) return;
    const first = await loadList();
    await open(first);
  };
  let attach = null;
  function init() {
    const input = $("wb-chat-input");
    if (!input) return;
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
    $("wb-chat-send").onclick = send;
    input.addEventListener("keydown", (e) => {
      if (e.key === "Escape" && busy && controller) { e.preventDefault(); controller.abort(); return; }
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
      searchTimer = setTimeout(async () => { const cur = chatId; await loadList(q ? undefined : cur, q); if (q) { const first = $("wb-chat-list").value; if (first) await open(+first); } }, 250);
    };
    $("wb-chat-list").onchange = (e) => open(e.target.value ? +e.target.value : null);
    $("wb-chat-rename").onclick = async () => {
      if (!chatId) return;
      const cur = ($("wb-chat-list").selectedOptions[0] || {}).textContent || "";
      const t = (prompt("Name for this chat?", cur) || "").trim();
      if (!t) return;
      await json("POST", API(pid, "/chats"), { id: chatId, title: t, messages });
      await loadList(chatId);
    };
    $("wb-chat-download").onclick = () => {
      if (!messages.length || typeof wbDownload !== "function") return;
      const title = ($("wb-chat-list").selectedOptions[0] || {}).textContent || "Chat";
      wbDownload(title, "# " + title + "\n\n" + messages.map((m) => (m.role === "user" ? "**You:** " : "**Assistant:** ") + m.content + (m.citations && m.citations.length && m.role === "assistant" ? "\n\n_Evidence: " + m.citations.filter((c) => new RegExp("\\b" + c.id + "\\b").test(m.content)).map((c) => "[" + c.id + "] " + c.title).join("; ") + "_" : "")).join("\n\n---\n\n") + "\n");
    };
    $("wb-chat-new").onclick = () => { $("wb-chat-list").value = ""; open(null); input.focus(); };
    $("wb-chat-delete").onclick = async () => {
      if (!chatId || !confirm("Delete this chat?")) return;
      await json("POST", API(pid, "/chats/" + chatId + "/delete"), {});
      const next = await loadList();
      await open(next);
    };
  }
  if (typeof document !== "undefined") { if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", init); else init(); }
})(typeof window !== "undefined" ? window : globalThis);
