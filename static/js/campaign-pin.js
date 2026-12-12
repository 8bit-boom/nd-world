"use strict";
// Pin to the Campaign Room from anywhere (GM only): right-click a link to an entity, quest, map, party, fight or page, or press Alt+P on the
// page you are on. The pin goes to the campaign you used last in the room (kept in this browser). The pure part (which page is which) is
// tested under Node (tests/campaign_pin.js).
(function (root) {
  // What a site address is, as a thing the Campaign Room can pin: {kind, ref} or null.
  function targetOf(href, origin) {
    let u;
    try { u = new URL(href, origin || (typeof location !== "undefined" ? location.href : "http://x")); } catch (e) { return null; }
    if (origin && u.origin !== new URL(origin).origin) return null;
    const p = u.pathname.replace(/\/+$/, "");
    let m;
    if ((m = /^\/entity\/(\d+)(?:\/.*)?$/.exec(p))) return { kind: "entity", ref: m[1] };
    if ((m = /^\/quests\/(\d+)$/.exec(p))) return { kind: "quest", ref: m[1] };
    if ((m = /^\/parties\/(\d+)$/.exec(p))) return { kind: "party", ref: m[1] };
    if ((m = /^\/combat\/(\d+)$/.exec(p))) return { kind: "fight", ref: m[1] };
    if ((m = /^\/pages\/(\d+)$/.exec(p))) return { kind: "page", ref: m[1] };
    if ((m = /^\/maps\/schematic\/([^/]+)(?:\/(?:view|edit))?$/.exec(p))) return { kind: "schematic", ref: decodeURIComponent(m[1]) };
    if ((m = /^\/maps\/([^/]+)$/.exec(p)) && !/^(new|schematic)$/.test(m[1])) return { kind: "map", ref: decodeURIComponent(m[1]) };
    if (p === "/cartographer" && u.searchParams.get("project")) return { kind: "project", ref: u.searchParams.get("project") };
    return null;
  }
  // The per-world key the room remembers its campaign under, and the address pins are posted to (no id = the world's first campaign).
  function campaignKey(world) { return "nd_campaign_id:" + (world || ""); }
  function itemsUrl(cid) { return cid ? "/api/campaign-room/" + cid + "/items" : "/api/campaign-room/items"; }
  const core = { targetOf, campaignKey, itemsUrl };
  if (typeof module !== "undefined" && module.exports) module.exports = core;
  root.ndCampaignPinCore = core;
  if (typeof document === "undefined" || document.documentElement.getAttribute("data-gm") !== "1") return;

  function notice(msg, bad, action) {
    const n = document.createElement("div");
    n.className = "fmt-notice" + (bad ? " fmt-notice-bad" : "");
    n.setAttribute("role", "status");
    const t = document.createElement("span"); t.textContent = msg; n.appendChild(t);
    if (action) { const b = document.createElement("button"); b.type = "button"; b.className = "fmt-notice-action"; b.textContent = action.label; b.onclick = () => { n.remove(); action.run(); }; n.appendChild(b); }
    document.body.appendChild(n);
    setTimeout(() => n.remove(), action ? 7000 : 4000);
  }
  let busy = false;
  async function pin(t, label) {
    if (!t || busy) return;
    busy = true;
    const key = campaignKey((document.body.dataset || {}).worldSlug);
    let cid = ""; try { cid = localStorage.getItem(key) || localStorage.getItem("nd_campaign_id") || ""; } catch (e) { /* default campaign */ }
    try {
      const post = (c) => fetch(itemsUrl(c), { method: "POST", credentials: "same-origin", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ kind: t.kind, ref: t.ref }) });
      let r = await post(cid);
      if (r.status === 404 && cid) {   // the remembered campaign is gone: forget it and use the world's first one
        try { localStorage.removeItem(key); localStorage.removeItem("nd_campaign_id"); } catch (e) { /* ok */ }
        cid = ""; r = await post("");
      }
      const d = await r.json().catch(() => ({}));
      const room = { label: "Open the room", run: () => { window.location.href = "/campaign" + (cid ? "?c=" + cid : ""); } };
      if (r.ok) {
        const it = (d.items || []).find((i) => i.id === d.added) || {};
        notice("🗝 Pinned “" + (label || it.title || t.kind) + "” to " + ((d.campaign && d.campaign.name) || "the Campaign Room") + (it.section ? " (" + it.section + ")" : "") + ".", false, room);
      } else if (r.status === 409) notice("Already in the Campaign Room.", false, room);
      else notice(d.detail || "Could not pin it.", true);
    } catch (e) { notice("Could not pin it.", true); }
    busy = false;
  }
  root.ndCampaignPin = { targetOf: (h) => targetOf(h, location.origin), pin };
  // Alt+P: pin the page you are on (not while typing)
  document.addEventListener("keydown", (e) => {
    if (!(e.altKey && !e.ctrlKey && !e.metaKey && e.key.toLowerCase() === "p")) return;
    const el = e.target;
    if (el && (el.isContentEditable || /^(INPUT|TEXTAREA|SELECT)$/.test(el.tagName))) return;
    const t = targetOf(location.href, location.origin);
    e.preventDefault();
    if (t) pin(t, (document.querySelector("h1") || {}).textContent && document.querySelector("h1").textContent.trim().slice(0, 60));
    else notice("This page cannot be pinned (open an entity, quest, map, party or fight first).", true);
  });
})(typeof window !== "undefined" ? window : globalThis);
