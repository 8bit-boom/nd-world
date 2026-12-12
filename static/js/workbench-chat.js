"use strict";
// The Workbench's Chat tab: talk to the AI about the project's world. Every message first looks up the best-matching passages of the project's sources
// (POST /api/ai/projects/{id}/evidence: the built-in world groups and the sources you added), sends them with your question as numbered evidence, and
// the answer cites them as [S1], [S2] ... (hover a citation to read the passage; click it to open the page). Chats are kept per project on the server.
(function (root) {
  const $ = (id) => document.getElementById(id);
  const API = (pid, path) => "/api/ai/projects/" + pid + path;
  const HISTORY = 14;          // how many earlier messages go with each question
  let pid = null, chatId = null, messages = [], busy = false;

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
    let list = null, code = null, codeInfo = "", para = [];
    const WF = root.wbFiles;
    const flushPara = () => { if (para.length) { out.push("<p>" + inline(para.join(" "), cites) + "</p>"); para = []; } };
    const flushList = () => { if (list) { out.push("<" + list.t + ">" + list.items.map((i) => "<li>" + inline(i, cites) + "</li>").join("") + "</" + list.t + ">"); list = null; } };
    for (const line of lines) {
      if (code) { if (/^```/.test(line)) { out.push((WF && WF.fence(codeInfo, code.join("\n"))) || "<pre><code>" + esc(code.join("\n")) + "</code></pre>"); code = null; } else code.push(line); continue; }
      if (/^```/.test(line)) { flushPara(); flushList(); code = []; codeInfo = line.slice(3); continue; }
      // a file the model made (the server writes [[file:ID|name|format|size]] in place of its nd-file block)
      const chipHtml = WF && pid ? WF.fileLine(pid, line) : null;
      if (chipHtml) { flushPara(); flushList(); out.push("<p>" + chipHtml + "</p>"); continue; }
      let m;
      if ((m = /^(#{1,4})\s+(.*)$/.exec(line))) { flushPara(); flushList(); out.push("<h" + (m[1].length + 2) + ">" + inline(m[2], cites) + "</h" + (m[1].length + 2) + ">"); continue; }
      if ((m = /^\s*[-*•]\s+(.*)$/.exec(line))) { flushPara(); if (!list || list.t !== "ul") { flushList(); list = { t: "ul", items: [] }; } list.items.push(m[1]); continue; }
      if ((m = /^\s*\d+[.)]\s+(.*)$/.exec(line))) { flushPara(); if (!list || list.t !== "ol") { flushList(); list = { t: "ol", items: [] }; } list.items.push(m[1]); continue; }
      if ((m = /^>\s?(.*)$/.exec(line))) { flushPara(); flushList(); out.push("<blockquote>" + inline(m[1], cites) + "</blockquote>"); continue; }
      if (!line.trim()) { flushPara(); flushList(); continue; }
      flushList(); para.push(line.trim());
    }
    if (code) out.push((WF && WF.fence(codeInfo, code.join("\n"))) || "<pre><code>" + esc(code.join("\n")) + "</code></pre>");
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
    if (m.role === "assistant") {
      body.innerHTML = m.content ? md(m.content, m.citations) : (m.state === "running" ? '<span class="wb-dots"><span></span><span></span><span></span></span>' : "");
      // a failed turn: the same "open Studio" hint a failed answer always had
      const h = (m.state === "error" || m.state === "interrupted") && m.error && window.ndStudioHint && window.ndStudioHint.hint(m.error);
      if (h) { const a = document.createElement("a"); a.href = h.href; a.textContent = " — " + h.label; body.appendChild(a); }
    } else body.textContent = m.content;
    wrap.appendChild(body);
    if (m.role === "user" && m.attachments && m.attachments.length && typeof ndAiRenderAttachmentChips === "function") wrap.appendChild(ndAiRenderAttachmentChips(m.attachments));
    if (m.role === "assistant") {
      if (m.ms) {
        const meta = document.createElement("div"); meta.className = "wb-msg-meta";
        meta.textContent = (m.ms / 1000).toFixed(m.ms < 10000 ? 1 : 0) + " s" + (m.think && m.think !== "off" ? " · think: " + m.think : "") + ((m.citations || []).length ? " · " + m.citations.length + " passages read" : "") + (m.sampling ? " · " + m.sampling : "");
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
    stopFollowing(); setBusy(false); say("");
    chatId = cid || null; messages = [];
    if (cid) {
      const r = await json("GET", API(pid, "/chats/" + cid));
      if (r.ok) messages = (r.data.messages || []).map((m) => ({ role: m.role, content: m.content, citations: m.citations || [], notes: m.notes, think: m.think, ms: m.ms, sampling: m.sampling, sampling_opts: m.sampling_opts, attachments: m.attachments, state: m.state, turn: m.turn, error: m.error }));
    }
    render();
    const run = window.wbTurn && wbTurn.running(messages);
    if (run && chatId === cid) resume(run);
  }

  // ── asking ──
  function project() { return (typeof _wbProject !== "undefined" && _wbProject) || {}; }
  // evidence null: the template the server fills with the passages it finds ({{EVIDENCE}})
  function systemPrompt(evidence) {
    const p = project(), ins = p.instructions || {};
    const world = (typeof WB_WORLD !== "undefined" && WB_WORLD) || "the campaign world";
    let s = "You are the World Workbench assistant for the game master of " + world + ", a tabletop role-playing campaign. Answer from the EVIDENCE passages below and from what the GM tells you in the conversation. " +
      "Cite the passages you use as [S1], [S2] (their numbers). If the evidence does not cover something, say so plainly and do not invent canon. " +
      "Everything here is GM-side material: if the GM asks for something for the players, keep hidden information out of it. Be concise and practical; use short paragraphs or lists.";
    const brief = [["Role", ins.role], ["Goal", ins.goal], ["Scope", ins.scope], ["Style", ins.style]].filter((x) => x[1]).map((x) => x[0] + ": " + x[1]).join("\n");
    if (brief) s += "\n\nProject brief:\n" + brief;
    if (p.notes) s += "\n\nProject notes:\n" + String(p.notes).slice(0, 1500);
    s += "\n\nEVIDENCE for the latest question:\n" + (evidence === null ? "{{EVIDENCE}}" : evidence.length ? evidence.map((c) => "[" + c.id + "] " + c.title + (c.kind ? " (" + c.kind + ")" : "") + ":\n" + c.excerpt).join("\n\n") : "(nothing in the sources matched this question)");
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
    if (busy) { cancelTurn(); return; }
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
    return ask("", { regenerate: true });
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
    h.innerHTML = msg.content ? md(msg.content, msg.citations) : '<span class="wb-dots"><span></span><span></span><span></span></span>';
    log.scrollTop = log.scrollHeight;
  }
  // the turn is over (finished, failed, stopped, interrupted): the saved answer replaces the one being written
  function finished(d) {
    const cid = chatId;
    const m = d.message;
    if (m && messages.length) {
      messages[messages.length - 1] = { role: "assistant", content: m.content || "", citations: m.citations || [], notes: m.notes, think: m.think, ms: m.ms, sampling: m.sampling, sampling_opts: m.sampling_opts, state: m.state, turn: m.turn, error: m.error };
    } else if (messages.length && messages[messages.length - 1].state === "running") {
      messages.pop();   // stopped before anything was written
    }
    stopFollowing();
    setBusy(false);
    say("");
    render();
    if (d.status === "done" && typeof wbNotify === "function") wbNotify("Your answer is ready.");
    if (cid) loadList(cid);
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
        if (typeof d.notes === "string") msg.notes = d.notes;
        if (d.note != null) say(d.note);
        paint(msg, false);
      },
      onDone: (d) => { if (mine === msg) finished(d); },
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
  async function ask(text, opts) {
    opts = opts || {};
    const regen = !!opts.regenerate;
    const atts = regen || !attach ? [] : attach.take();
    if (regen) messages.pop();   // the old answer; the question stays
    else messages.push(atts.length ? { role: "user", content: text, attachments: atts } : { role: "user", content: text });
    const live = { role: "assistant", content: "", citations: [], think: wbThink(), state: "running" };
    messages.push(live);
    render();
    stopAsked = false; turnNow = null; mine = live;
    setBusy(true);
    say("Sending…");
    const tier = wbThinkTier(wbThink());
    const body = {
      client_key: "t" + Date.now().toString(36) + Math.random().toString(36).slice(2, 10),
      chat_id: chatId || undefined, text: regen ? undefined : text, regenerate: regen, attachments: atts.length ? atts : undefined,
      think: wbThink(), tier, native: typeof _wbNative !== "undefined" && !!_wbNative, extra_passes: typeof wbExtraPasses === "function" && wbExtraPasses(),
      preserve: wbPreserve(), deep: !!($("wb-deep") && $("wb-deep").checked), add_files_to_sources: !!($("wb-add-files") && $("wb-add-files").checked), window: await windowTokens(), system_template: systemPrompt(null),
    };
    // submitted (again, with the same key, when the connection drops: the server starts it only once)
    let r = null;
    for (let attempt = 1; attempt <= 7; attempt++) {
      try { r = await json("POST", API(pid, "/turns"), body); } catch (e) { r = null; }
      if (r && !wbTurn.transient(r.status)) break;
      r = null;
      say("Connection lost… trying again (" + attempt + ")");
      await sleep(wbTurn.delay(attempt));
      if (mine !== live) return;   // another chat was opened meanwhile
    }
    if (mine !== live) return;
    if (!r || !r.ok) {
      // not submitted: the question goes back into the box (a regenerate: the chat as the server has it)
      const why = r ? ((r.data && r.data.detail) || "The server refused the question (" + r.status + ").") : "Could not reach the server. Your question is back in the box.";
      stopFollowing(); setBusy(false);
      if (regen || (r && r.status === 409)) { if (!regen) { const input = $("wb-chat-input"); if (input && !input.value) input.value = text; } if (chatId) await open(chatId); else render(); }
      else { messages.splice(messages.length - 2); render(); const input = $("wb-chat-input"); if (input && !input.value) input.value = text; }
      say(why);
      return;
    }
    chatId = r.data.chat_id;
    loadList(chatId);
    followTurn(r.data.turn_id);
  }

  // ── wiring ──
  // an unsent question survives a reload (this browser only), per user and project
  function draftKey() { return root.ndComposer && typeof document !== "undefined" ? root.ndComposer.key("wb", document.body.dataset.userId, pid) : ""; }
  root.wbChatLoad = async function (projectId) {
    pid = projectId; chatId = null; messages = [];
    stopFollowing();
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
