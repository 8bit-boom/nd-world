"use strict";
// Bounded, per-user/per-world quick access. The browser keeps visit state;
// content and write permissions are still enforced by the Rust routes.
(function (root) {
  const LIMIT = 12;
  const PREFIX = "nd_quick_access:";
  const MUTATING_PATH = /(^|\/)(?:api|new|edit|delete|login|logout|settings|account|switch)(?:\/|$)/;

  function cleanHref(href, origin) {
    try {
      const raw = String(href || "");
      if (!raw.startsWith("/") || raw.startsWith("//") || raw.includes("\\")) return "";
      const url = new URL(raw, origin || "http://nd-world.local");
      if (url.protocol !== "http:" && url.protocol !== "https:") return "";
      if (origin && url.origin !== origin) return "";
      if (!url.pathname || !url.pathname.startsWith("/") || url.pathname.startsWith("//") || url.pathname.includes("\\")) return "";
      if (url.pathname === "/" || MUTATING_PATH.test(url.pathname)) return "";
      return url.pathname;
    } catch (e) {
      return "";
    }
  }

  function storageKey(userId, worldId) {
    const user = String(userId || "").trim();
    const world = String(worldId || "").trim();
    return user && world ? PREFIX + user + ":" + world : "";
  }

  function remember(entries, item, limit) {
    const href = cleanHref(item && item.href);
    if (!href || !item.label) return Array.isArray(entries) ? entries.slice(0, limit || LIMIT) : [];
    const next = (Array.isArray(entries) ? entries : []).filter((old) => old && cleanHref(old.href) !== href);
    next.unshift({
      href: href,
      label: String(item.label).trim().slice(0, 120),
      at: Number.isFinite(item.at) ? item.at : Date.now()
    });
    return next.slice(0, limit || LIMIT);
  }

  function read(storage, key) {
    if (!storage || !key) return [];
    try {
      const raw = JSON.parse(storage.getItem(key) || "[]");
      if (!Array.isArray(raw)) return [];
      return raw.reduceRight((out, item) => {
        if (!item || typeof item.href !== "string" || typeof item.label !== "string") return out;
        return remember(out, item, LIMIT);
      }, []).slice(0, LIMIT);
    } catch (e) {
      return [];
    }
  }

  function actions(canEdit, isGm) {
    if (!canEdit) return [];
    const out = [
      { id: "new-npc", label: "New NPC", sub: "create entity", href: "/new?kind=character", kw: "character person" },
      { id: "new-note", label: "New note", sub: "create entity", href: "/new?kind=note", kw: "lore" },
      { id: "new-quest", label: "New quest", sub: "create", href: "/quests/new" },
      { id: "new-session", label: "New session", sub: "create", href: "/sessions/new", kw: "recap" },
      { id: "import", label: "Import content", sub: "upload / import", href: "/import" }
    ];
    if (isGm) {
      out.push(
        { id: "session-room", label: "Open Session Room", sub: "active campaign", href: "/room", kw: "resume prep play" },
        { id: "studio-settings", label: "Studio settings", sub: "settings", href: "/settings?tab=system#studio-server", kw: "unsloth ai key tts stt" },
        { id: "studio-memory", label: "Chat model memory & context", sub: "Studio", href: "/settings?tab=system#cl-card", kw: "kv cache context vram load" },
        { id: "studio-caps", label: "What can Studio do?", sub: "Studio", href: "/settings?tab=system#studio-caps-btn", kw: "capabilities diagnose" },
        { id: "studio-export", label: "Export a model to GGUF", sub: "Studio", href: "/settings?tab=system#studio-export-card", kw: "gguf fine-tune checkpoint" },
        { id: "background-jobs", label: "Background jobs", sub: "status", href: "/background-jobs", kw: "tasks progress queue" },
        { id: "workbench", label: "World Workbench", sub: "AI", href: "/workbench", kw: "project agent sources" }
      );
    }
    return out;
  }

  function pageLabel() {
    const title = String(document.title || "").trim();
    return title.replace(/\s+[—-]\s+(?:N&D World|Neon & Dragons)(?:.*)?$/i, "").trim().slice(0, 120);
  }

  function bootBrowser() {
    const body = document.body;
    if (!body || body.classList.contains("nd-embed")) return;
    const key = storageKey(body.dataset.userId, body.dataset.worldId);
    const items = () => read(window.localStorage, key);
    const save = (next) => {
      try {
        if (key) window.localStorage.setItem(key, JSON.stringify(next));
      } catch (e) { /* private mode or a full storage: quick access remains optional */ }
    };
    const href = cleanHref(location.pathname, location.origin);
    if (href) save(remember(items(), { href: href, label: pageLabel(), at: Date.now() }, LIMIT));

    function mount(host) {
      if (!host || !key) return;
      const recent = items();
      if (!recent.length) return;
      host.hidden = false;
      host.textContent = "";
      const head = document.createElement("div");
      head.className = "qa-head";
      const h = document.createElement("h2");
      h.className = "dash-heading";
      h.textContent = "↩ Continue";
      const clear = document.createElement("button");
      clear.type = "button";
      clear.className = "qa-clear";
      clear.textContent = "Clear";
      clear.title = "Clear recent destinations on this browser";
      clear.addEventListener("click", () => {
        try { window.localStorage.removeItem(key); } catch (e) { /* already cleared in memory */ }
        host.hidden = true;
      });
      head.append(h, clear);
      const grid = document.createElement("div");
      grid.className = "qa-grid";
      recent.slice(0, 6).forEach((item, index) => {
        const link = document.createElement("a");
        link.className = "qa-card" + (index === 0 ? " qa-primary" : "");
        link.href = item.href;
        const label = document.createElement("span");
        label.className = "qa-label";
        label.textContent = item.label || item.href;
        const hint = document.createElement("span");
        hint.className = "qa-hint";
        hint.textContent = index === 0 ? "Resume last task" : "Recent";
        link.append(label, hint);
        grid.append(link);
      });
      host.append(head, grid);
    }

    root.ndQuickAccess = {
      LIMIT: LIMIT,
      cleanHref: cleanHref,
      storageKey: storageKey,
      remember: remember,
      read: read,
      actions: actions,
      items: items,
      canEdit: body.dataset.canEdit === "1",
      isGm: document.documentElement.dataset.gm === "1",
      mount: mount
    };
    document.querySelectorAll("[data-quick-access]").forEach(mount);
  }

  const api = {
    LIMIT: LIMIT,
    cleanHref: cleanHref,
    storageKey: storageKey,
    remember: remember,
    read: read,
    actions: actions,
    items: () => [],
    canEdit: false,
    isGm: false
  };
  root.ndQuickAccess = api;
  if (typeof module !== "undefined" && module.exports) module.exports = api;
  if (typeof document !== "undefined") {
    if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", bootBrowser);
    else bootBrowser();
  }
})(typeof window !== "undefined" ? window : globalThis);
