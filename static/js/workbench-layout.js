"use strict";
// The World Workbench's interface layouts: four for a computer, four for a phone, chosen separately and remembered in this browser.
//
// There is one set of controls. A layout only says into which "slot" each block of the page goes (the same nodes are moved, so ids, values
// and listeners stay), and static/css/workbench-layout.css arranges the rest from <html data-wb-layout="…">. Without this script the page is
// the Classic layout.
(function (root) {
  const PHONE = "(max-width: 760px)";
  const LAYOUTS = { desktop: ["classic", "focus", "studio", "compact"], phone: ["classic", "menu", "bottom", "reader"] };
  const DEFAULTS = { desktop: "classic", phone: "menu" };
  const KEYS = { desktop: "nd-wb-layout-desktop", phone: "nd-wb-layout-phone" };
  const BLOCKS = ["tabs", "projects", "chatbar", "answer", "look"];
  const PRIMARY_PANELS = ["chat", "entities", "changes"];
  const SECONDARY_PANELS = ["sources", "agent", "plan", "media", "audit", "reports", "project"];
  const CLASSIC = { projects: "side", tabs: "top", answer: "top", chatbar: "chathome", look: "look" };
  // slot per block; `menu` / `set` say which buttons the layout needs (and `menu` what it is called)
  const PLANS = {
    desktop: {
      classic: { slots: CLASSIC },
      focus: { slots: { projects: "nav", tabs: "nav", chatbar: "nav", answer: "set", look: "look" }, menu: "Panels", set: true, fill: true },
      studio: { slots: { projects: "side", tabs: "side", chatbar: "side", answer: "inspector", look: "look" }, fill: true },
      compact: { slots: { projects: "top", tabs: "top", answer: "top", chatbar: "chathome", look: "look" }, folded: true, fill: true },
    },
    phone: {
      classic: { slots: CLASSIC },
      menu: { slots: { tabs: "nav", projects: "nav", chatbar: "nav", answer: "nav", look: "nav" }, menu: "Menu", fill: true },
      bottom: { slots: { tabs: "botbar", projects: "nav", chatbar: "nav", answer: "set", look: "set" }, menu: "More", set: true, bar: true, fill: true },
      reader: { slots: { tabs: "nav", projects: "nav", chatbar: "nav", answer: "nav", look: "nav" }, menu: "Menu", fill: true },
    },
  };
  // within one slot the blocks keep this order
  const ORDER = { side: ["projects", "tabs", "chatbar"], top: ["projects", "tabs", "answer"], nav: ["tabs", "answer", "projects", "chatbar", "look"], set: ["answer", "look"] };

  function pick(mode, stored) { return LAYOUTS[mode].indexOf(stored) >= 0 ? stored : DEFAULTS[mode]; }
  function plan(mode, name) { return PLANS[mode][pick(mode, name)]; }
  // what is switched on, in one line, for the layouts that keep the settings out of sight
  function modesLine(state, t) {
    const out = [t("Effort") + ": " + state.effort];
    if (state.create) out.push("✨ " + t("Create"));
    if (state.paste) out.push("✍ " + t("Entity text"));
    if (state.askFirst) out.push("❓ " + t("Ask me first"));
    if (state.web) out.push("🌐 " + t("Web"));
    if (state.deep) out.push(t("Deep read"));
    if (state.variants > 1) out.push(t("Variants") + " " + state.variants);
    if (state.options) out.push(t("Text options") + " " + state.options);
    return out.join(" · ");
  }

  function defaultFold(mode, layout, block, folded) {
    return !!folded || (block === "answer" && layout === "classic" && mode === "desktop");
  }
  const api = { LAYOUTS, DEFAULTS, KEYS, BLOCKS, PRIMARY_PANELS, SECONDARY_PANELS, PLANS, ORDER, pick, plan, modesLine, defaultFold };
  if (typeof module !== "undefined" && module.exports) module.exports = api;
  root.wbLayout = api;
  if (typeof document === "undefined" || !document.getElementById("wb-nav")) return;

  const $ = (id) => document.getElementById(id);
  const html = document.documentElement;
  const t = (s) => (root.ndI18n && root.ndI18n.t ? root.ndI18n.t(s) : s);
  const store = {
    get(k) { try { return localStorage.getItem(k) || ""; } catch (e) { return ""; } },
    set(k, v) { try { localStorage.setItem(k, v); } catch (e) { /* private window: the choice lasts until the page is left */ } },
  };
  const chosen = { desktop: pick("desktop", store.get(KEYS.desktop)), phone: pick("phone", store.get(KEYS.phone)) };
  const media = root.matchMedia ? root.matchMedia(PHONE) : { matches: false };
  const mode = () => (media.matches ? "phone" : "desktop");
  const current = () => plan(mode(), chosen[mode()]);
  const nodes = { tabs: $("project-workbench-tabs"), projects: $("wb-projects"), chatbar: $("wb-chat-bar"), answer: $("wb-answer"), look: $("wb-look") };
  const slot = (name) => $("wb-slot-" + name);
  const drawers = { nav: { el: $("wb-nav"), btn: $("wb-menu-btn") }, set: { el: $("wb-set"), btn: $("wb-set-btn") } };
  let open = "";
  const longPlaceholder = ($("wb-chat-input") || {}).placeholder || "";

  // ── drawers and sheets ──────────────────────────────────────────────────────────────────────────────────────────
  function closeDrawer(keepFocus) {
    if (!open) return;
    const d = drawers[open];
    open = "";
    if (root.ndModal) root.ndModal.close(d.el);
    d.el.hidden = true;
    $("wb-backdrop").hidden = true;
    d.btn.setAttribute("aria-expanded", "false");
    html.removeAttribute("data-wb-open");
    if (!keepFocus && d.btn.getClientRects().length) d.btn.focus();
  }
  function openDrawer(name) {
    closeDrawer(true);
    closeLook();
    const d = drawers[name];
    open = name;
    d.el.hidden = false;
    $("wb-backdrop").hidden = false;
    if (name === "nav" || name === "set") loadAnswerSettings();
    d.btn.setAttribute("aria-expanded", "true");
    html.setAttribute("data-wb-open", name);
    const close = d.el.querySelector("[data-wb-close]");
    if (root.ndModal) root.ndModal.open(d.el, close, { onEscape: () => closeDrawer() });
    else close.focus();
  }

  // ── the layout picker (a small panel under its button; in the phone's Menu layouts it lives in the menu) ──────────
  function closeLook(focus) {
    const pop = slot("look");
    if (pop.hidden) return;
    pop.hidden = true;
    $("wb-look-btn").setAttribute("aria-expanded", "false");
    if (focus) $("wb-look-btn").focus();
  }
  function toggleLook() {
    const pop = slot("look");
    if (!pop.hidden) { closeLook(true); return; }
    pop.hidden = false;
    $("wb-look-btn").setAttribute("aria-expanded", "true");
    $("wb-look-" + (mode() === "phone" ? "phone" : "desktop")).focus();
  }

  // ── fold-away blocks (Classic may fold them, Compact starts folded) ─────────────────────────────────────────────
  function foldKey(what) { return "nd-wb-fold-" + what + "-" + mode() + "-" + chosen[mode()]; }
  function setFold(what, folded, remember) {
    const btn = $("wb-" + what + "-toggle");
    const body = what === "answer" ? $("wb-answer-body") : $("wb-chat-bar");
    btn.setAttribute("aria-expanded", String(!folded));
    body.classList.toggle("wb-folded", folded);
    if (what === "answer" && !folded) loadAnswerSettings();
    if (remember) store.set(foldKey(what), folded ? "1" : "0");
  }
  function loadAnswerSettings() {
    if (root.wbLoadAnswerSettings) root.wbLoadAnswerSettings();
  }

  // Menu, Bottom bar and Reader on a phone show a new question from its first line, not from the buttons under it: the conversation has just scrolled to its end
  function readQuestions() {
    const log = $("wb-chat-log");
    if (!log || !root.MutationObserver) return;
    const seen = new WeakSet();
    new root.MutationObserver(() => {
      if (mode() !== "phone" || !current().fill) return;
      const form = [...log.querySelectorAll("form.wb-ask:not(.wb-ask-done)")].pop();
      if (!form || seen.has(form)) return;
      seen.add(form);
      // the opened-up composer folds to its one line unless something is being written in it
      const compose = $("wb-chat-compose");
      if (compose && !$("wb-chat-input").value) compose.classList.remove("wb-typing");
      setTimeout(() => { if (form.isConnected) log.scrollTop += form.getBoundingClientRect().top - log.getBoundingClientRect().top - 8; }, 150);
    }).observe(log, { childList: true, subtree: true });
  }

  // ── what is switched on ──────────────────────────────────────────────────────────────────────────────────────────
  const pressed = (id) => { const e = $(id); return !!e && e.getAttribute("aria-pressed") === "true"; };
  function modes() {
    const box = $("wb-modes");
    if (!box) return;
    const p = current();
    const hidden = p.slots.answer === "nav" || p.slots.answer === "set" || (p.slots.answer === "top" && $("wb-answer-toggle").getAttribute("aria-expanded") === "false");
    box.hidden = !hidden;
    if (!hidden) return;
    const effort = document.querySelector("#wb-think-seg [aria-pressed='true']");
    const count = (($("wb-opts-state") || {}).textContent || "").replace(/\D/g, "");
    const state = {
      effort: effort ? effort.textContent.trim() : t("Off"), create: pressed("wb-create"), paste: pressed("wb-paste-ready"), askFirst: pressed("wb-ask-first"), web: pressed("wb-web-mode"),
      deep: !!($("wb-deep") || {}).checked, variants: Number(($("wb-variants-pick") || {}).value) || 1, options: Number(count) || 0,
    };
    // Menu and Reader are the conversation and the composer: they say something only when something is switched on
    const nothing = !state.create && !state.paste && !state.askFirst && !state.web && !state.deep && state.variants < 2 && !state.options && (!effort || effort.dataset.think === "off");
    if (nothing && mode() === "phone" && p.slots.answer === "nav") { box.hidden = true; return; }
    const line = modesLine(state, t);
    if (box.textContent !== line) box.textContent = line;
    box.setAttribute("aria-label", t("Answer settings") + ": " + line);
  }

  // ── which panel is open ──────────────────────────────────────────────────────────────────────────────────────────
  function panel() {
    const b = document.querySelector("#project-workbench-tabs [data-wb-panel][aria-selected='true']");
    return b ? b.dataset.wbPanel : "chat";
  }
  function panelChanged() {
    const name = panel();
    const p = current();
    html.setAttribute("data-wb-at", name);
    const elsewhere = name !== "chat" && !!p.menu && !p.bar;
    const label = $("wb-panel-name");
    const tab = document.querySelector("#project-workbench-tabs [data-wb-panel='" + name + "']");
    const visual = tab && tab.dataset.wbSecondary ? $("wb-more-panels") : tab;
    label.hidden = !elsewhere;
    label.textContent = elsewhere && tab ? tab.textContent : "";
    $("wb-back-chat").hidden = !elsewhere;
    // in the scrolling bottom bar the panel in use is kept in sight
    if (p.bar && visual) { const strip = nodes.tabs; const left = visual.offsetLeft - strip.offsetLeft - (strip.clientWidth - visual.offsetWidth) / 2; strip.scrollLeft = Math.max(0, left); }
    measure();
  }

  // ── sizes the style sheet needs ──────────────────────────────────────────────────────────────────────────────────
  function measure() {
    const bar = document.querySelector("body > .topbar");
    const top = bar && bar.offsetWidth > 300 && bar.offsetHeight < 200 && getComputedStyle(bar).position !== "static" ? bar.offsetHeight : 0;
    html.style.setProperty("--wb-top", top + "px");
    const bot = slot("botbar");
    html.style.setProperty("--wb-bot", (bot.hidden ? 0 : bot.offsetHeight) + "px");
  }

  function apply() {
    closeDrawer(true);
    closeLook();
    const m = mode(), name = chosen[m], p = current();
    html.setAttribute("data-wb-mode", m);
    html.setAttribute("data-wb-layout", name);
    html.toggleAttribute("data-wb-fill", !!p.fill);
    const slots = new Map();
    BLOCKS.forEach((b) => { const s = p.slots[b]; if (!slots.has(s)) slots.set(s, []); slots.get(s).push(b); });
    slots.forEach((blocks, s) => {
      const order = ORDER[s] || blocks;
      blocks.sort((a, b) => order.indexOf(a) - order.indexOf(b)).forEach((b) => slot(s).appendChild(nodes[b]));
    });
    const bot = slot("botbar");
    bot.hidden = !p.bar;
    // the two buttons sit in the header, or at the end of the bottom bar
    const menu = $("wb-menu-btn"), set = $("wb-set-btn");
    menu.hidden = !p.menu;
    set.hidden = !p.set;
    $("wb-menu-label").textContent = t(p.menu || "Menu");
    // the bottom bar has room for a short word only; a phone has room for a short invitation only
    set.lastElementChild.textContent = t(p.bar ? "Settings" : "Answer settings");
    const input = $("wb-chat-input");
    if (input) input.placeholder = m === "phone" ? t("Ask about your world…") : longPlaceholder;
    if (p.bar) { bot.appendChild(set); bot.appendChild(menu); }
    else {
      const head = document.querySelector(".wb-head");
      head.insertBefore(menu, head.firstChild);
      slot("head").insertBefore(set, $("wb-look-btn"));
    }
    $("wb-look-btn").hidden = p.slots.look !== "look";
    $("wb-answer-toggle").hidden = !(p.slots.answer === "top");
    $("wb-chat-toggle").hidden = !p.folded;
    const fold = (what) => { const v = store.get(foldKey(what)); return v ? v === "1" : defaultFold(m, name, what, p.folded); };
    setFold("answer", p.slots.answer === "top" && fold("answer"));
    setFold("chat", !!p.folded && fold("chat"));
    if ($("wb-answer-body").getClientRects().length) loadAnswerSettings();
    $("wb-look-desktop").value = chosen.desktop;
    $("wb-look-phone").value = chosen.phone;
    $("wb-look-desktop").closest("label").classList.toggle("wb-look-other", m !== "desktop");
    $("wb-look-phone").closest("label").classList.toggle("wb-look-other", m !== "phone");
    panelChanged();
    modes();
  }

  function choose(m, value) {
    const had = document.activeElement;
    chosen[m] = pick(m, value);
    store.set(KEYS[m], chosen[m]);
    if (m !== mode()) return;
    apply();
    // the picker may have moved: keep the keyboard somewhere visible
    if (had && had.getClientRects().length) had.focus();
    else { const back = current().slots.look === "look" ? $("wb-look-btn") : $("wb-menu-btn"); back.focus(); }
  }

  $("wb-menu-btn").addEventListener("click", () => (open === "nav" ? closeDrawer() : openDrawer("nav")));
  $("wb-set-btn").addEventListener("click", () => (open === "set" ? closeDrawer() : openDrawer("set")));
  $("wb-backdrop").addEventListener("click", () => closeDrawer());
  document.querySelectorAll("[data-wb-close]").forEach((b) => b.addEventListener("click", () => closeDrawer()));
  $("wb-look-btn").addEventListener("click", toggleLook);
  $("wb-look-desktop").addEventListener("change", (e) => choose("desktop", e.target.value));
  $("wb-look-phone").addEventListener("change", (e) => choose("phone", e.target.value));
  document.addEventListener("keydown", (e) => { if (e.key === "Escape" && !slot("look").hidden) { e.preventDefault(); closeLook(true); } });
  document.addEventListener("pointerdown", (e) => {
    if (!slot("look").hidden && !slot("look").contains(e.target) && !$("wb-look-btn").contains(e.target)) closeLook();
    const c = $("wb-chat-compose");
    // (the tag list and chips belong to the box: shrinking it under a tap would move the tapped row away)
    if (c && !c.contains(e.target) && !(e.target.closest && e.target.closest("#wb-tag-pop, #wb-tags"))) c.classList.remove("wb-typing");
  });
  ["answer", "chat"].forEach((what) => $("wb-" + what + "-toggle").addEventListener("click", (e) => { setFold(what, e.currentTarget.getAttribute("aria-expanded") === "true", true); modes(); }));
  $("wb-modes").addEventListener("click", () => {
    const where = current().slots.answer;
    if (where === "nav" || where === "set") { openDrawer(where); nodes.answer.scrollIntoView({ block: "start" }); }
    else { setFold("answer", false, true); modes(); nodes.answer.scrollIntoView({ block: "nearest" }); }
  });
  $("wb-back-chat").addEventListener("click", () => { if (root.showProjectWorkbenchPanel) root.showProjectWorkbenchPanel("chat"); });

  // choosing where to go (a panel, a project, a chat) closes the drawer; switching settings on and off keeps it open
  ["nav", "set"].forEach((n) => {
    drawers[n].el.addEventListener("click", (e) => {
      if (e.target.closest("[data-wb-panel], .wb-proj, #wb-projects > .new-chat-btn, #wb-chat-new")) closeDrawer(true);
    });
    drawers[n].el.addEventListener("change", (e) => { if (e.target.id === "wb-chat-list") closeDrawer(true); });
  });

  const compose = $("wb-chat-compose");
  if (compose) {
    compose.addEventListener("focusin", () => compose.classList.add("wb-typing"));
    compose.addEventListener("keydown", (e) => { if (e.key === "Escape") compose.classList.remove("wb-typing"); });
  }

  if (root.MutationObserver) {
    // another dialog opened from a drawer (new project, compare, ...) takes over: the drawer must not keep the keyboard
    new MutationObserver((list) => {
      for (const m of list) for (const n of m.addedNodes) if (n.nodeType === 1 && (n.classList.contains("wb-dialog-back") || n.tagName === "DIALOG")) closeDrawer(true);
    }).observe(document.body, { childList: true });
    new MutationObserver(panelChanged).observe(nodes.tabs, { attributes: true, subtree: true, attributeFilter: ["aria-selected"] });
    let queued = false;
    const later = () => { if (queued) return; queued = true; setTimeout(() => { queued = false; modes(); }, 0); };
    new MutationObserver(later).observe(nodes.answer, { subtree: true, childList: true, characterData: true, attributes: true, attributeFilter: ["aria-pressed"] });
    nodes.answer.addEventListener("change", later);
  }

  // the phone keyboard: the page shrinks above it (--kb-inset), the bottom bar steps aside and the composer stays in sight
  function viewport() {
    const vv = root.visualViewport;
    const up = !!vv && root.innerHeight - vv.height * (vv.scale || 1) > 120; // a pinch zoom is not a keyboard
    html.toggleAttribute("data-wb-kb", up);
    measure();
    if (up && document.activeElement && document.activeElement.id === "wb-chat-input") document.activeElement.scrollIntoView({ block: "nearest" });
  }
  if (root.visualViewport) root.visualViewport.addEventListener("resize", viewport);
  if (root.ResizeObserver && $("wb-chat-log")) new root.ResizeObserver(measure).observe($("wb-chat-log"));
  root.addEventListener("resize", measure);
  if (media.addEventListener) media.addEventListener("change", apply);
  readQuestions();
  apply();
  // the dictionary, the bottom navigation and the fonts arrive after this script
  document.addEventListener("DOMContentLoaded", () => { apply(); });
  root.addEventListener("load", () => { $("wb-menu-label").textContent = t(current().menu || "Menu"); panelChanged(); modes(); });
})(typeof window !== "undefined" ? window : globalThis);
