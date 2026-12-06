"use strict";
// Player Home's "Do now" cards use the same authoritative /hub/now payload as
// the character hub, so turn, handout and schedule state cannot drift.
(function (root) {
  function nextActions(character, data) {
    const id = character && character.id;
    if (!id || !data) return [];
    const actions = [];
    const combat = data.combat;
    if (combat) {
      const label = combat.turn === "me" ? "⚔ Your turn"
        : combat.next_is_me ? "⚔ You’re up next"
        : combat.turn === "choose" ? "⚔ Choose who acts next"
        : combat.turn === "choosing" ? "⚔ The table is choosing next"
        : combat.turn === "pc" ? "⚔ " + (combat.name || "An ally") + " is acting"
        : "⚔ Combat is running";
      actions.push({ href: "/characters/" + id + "#hub-sheet", label, urgent: combat.turn === "me" || combat.turn === "choose" || !!combat.next_is_me });
    }
    if (data.handouts_new > 0) {
      actions.push({
        href: "/characters/" + id + "#hub-handouts",
        label: "📬 " + data.handouts_new + " new handout" + (data.handouts_new === 1 ? "" : "s"),
        urgent: true
      });
    }
    if (data.next_session && data.next_session.starts_at) {
      actions.push({
        href: data.schedule_href || "/schedule",
        label: "📅 " + (data.next_session.title || "Next session"),
        detail: data.next_session.starts_at
      });
    } else if (data.polls_waiting > 0) {
      actions.push({
        href: data.schedule_href || "/schedule",
        label: "📅 " + data.polls_waiting + " poll" + (data.polls_waiting === 1 ? "" : "s") + " waiting",
        urgent: true
      });
    }
    return actions;
  }

  const api = { nextActions };
  if (typeof module !== "undefined" && module.exports) module.exports = api;
  root.playerHomeNow = api;
  if (typeof document === "undefined") return;

  const section = document.getElementById("ps-now");
  if (!section) return;
  const characters = Array.from(section.querySelectorAll("[data-ps-character]")).map((node) => ({
    id: Number(node.dataset.psCharacter),
    name: node.dataset.psName || "Character"
  })).filter((character) => character.id > 0);
  if (!characters.length) return;
  section.hidden = false;

  const cards = document.createElement("div");
  cards.className = "ps-now-grid";
  const head = document.createElement("div");
  head.className = "ps-now-head";
  const title = document.createElement("h2");
  title.id = "ps-now-title";
  title.className = "ps-heading";
  title.textContent = "⚡ What do I do now?";
  const refresh = document.createElement("button");
  refresh.type = "button";
  refresh.className = "ps-btn";
  refresh.textContent = "Refresh";
  head.append(title, refresh);
  section.replaceChildren(head, cards);

  function actionLink(action) {
    const link = document.createElement("a");
    link.className = "ps-now-action" + (action.urgent ? " ps-now-urgent" : "");
    link.href = action.href;
    const label = document.createElement("strong");
    label.textContent = action.label;
    link.appendChild(label);
    if (action.detail) {
      const detail = document.createElement("span");
      detail.textContent = new Date(action.detail).toLocaleString([], {
        weekday: "short", day: "numeric", month: "short", hour: "2-digit", minute: "2-digit"
      });
      link.appendChild(detail);
    }
    return link;
  }

  async function load() {
    refresh.disabled = true;
    section.setAttribute("aria-busy", "true");
    cards.replaceChildren();
    let failed = 0;
    const results = await Promise.all(characters.map(async (character) => {
      try {
        const response = await fetch("/api/characters/" + character.id + "/hub/now", { credentials: "same-origin" });
        if (!response.ok) throw new Error("HTTP " + response.status);
        return { character, data: await response.json() };
      } catch (error) {
        failed++;
        return { character, data: null };
      }
    }));
    results.forEach(({ character, data }) => {
      const card = document.createElement("div");
      card.className = "ps-now-card";
      const heading = document.createElement("a");
      heading.className = "ps-now-name";
      heading.href = "/characters/" + character.id;
      heading.textContent = character.name;
      card.appendChild(heading);
      const actions = nextActions(character, data);
      if (!actions.length) {
        const open = document.createElement("a");
        open.className = "ps-now-action";
        open.href = "/characters/" + character.id;
        open.textContent = data ? "Open character" : "Could not load live tasks";
        card.appendChild(open);
      } else {
        actions.forEach((action) => card.appendChild(actionLink(action)));
      }
      cards.appendChild(card);
    });
    let error = section.querySelector(".ps-now-error");
    if (failed && !error) {
      error = document.createElement("p");
      error.className = "ps-now-error";
      error.setAttribute("role", "alert");
      error.textContent = "Some live tasks could not be loaded. Refresh to try again.";
      section.appendChild(error);
    } else if (!failed && error) {
      error.remove();
    }
    section.removeAttribute("aria-busy");
    refresh.disabled = false;
  }
  refresh.addEventListener("click", load);
  load();
})(typeof window !== "undefined" ? window : globalThis);
