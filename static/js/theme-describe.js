"use strict";
// "Describe the theme" on the theme page (docs/WORLD_THEMES_PLAN.md TH-14): sends the GM's words to POST /worlds/{id}/theme/draft/describe (a background AI
// task), then loads the page again so that the draft, its preview and the editor show the answer. What was asked and chosen is kept in this tab's storage for
// "Another one", "Darker", "Calmer" and "Stranger". The same file runs the "Copy the prompt for a chat AI" button.
(function () {
  const copy = document.getElementById("theme-prompt-copy");
  if (copy) copy.addEventListener("click", async () => {
    const box = document.getElementById("theme-prompt"), said = document.getElementById("theme-prompt-said");
    box.select();
    let ok = false;
    try { await navigator.clipboard.writeText(box.value); ok = true; } catch (e) { try { ok = document.execCommand("copy"); } catch (e2) { /* the text stays selected */ } }
    said.textContent = ok ? "Copied." : "Select the text and copy it.";
  });

  const form = document.getElementById("theme-describe");
  if (!form) return;
  const world = form.dataset.world, store = "nd_theme_describe_" + world;
  const text = form.querySelector("textarea"), status = document.getElementById("theme-describe-status");
  const more = document.getElementById("theme-describe-more"), stop = document.getElementById("theme-describe-stop");
  let kept = {};
  try { kept = JSON.parse(sessionStorage.getItem(store) || "{}") || {}; } catch (e) { /* nothing kept */ }
  text.value = kept.description || "";
  more.hidden = !kept.fields;
  let running = null;

  function say(words, bad) {
    status.textContent = words || "";
    status.classList.toggle("te-error", !!bad);
  }
  if (kept.said) say(kept.said, false);
  function busy(on) {
    form.querySelectorAll("button").forEach((b) => { if (b !== stop) b.disabled = on; });
    stop.hidden = !on;
  }
  function keep(extra) {
    kept = Object.assign(kept, extra);
    try { sessionStorage.setItem(store, JSON.stringify(kept)); } catch (e) { /* private mode */ }
  }

  async function ask(body) {
    const description = text.value.trim();
    if (!description) { say("Describe the look you want first.", true); text.focus(); return; }
    running = new AbortController();
    busy(true);
    say("Asking the model…");
    try {
      const r = await (window.ndAiFetch || fetch)(`/worlds/${world}/theme/draft/describe`, {
        method: "POST", credentials: "same-origin", signal: running.signal,
        headers: { "Content-Type": "application/json", Accept: "application/json" }, body: JSON.stringify(Object.assign({ description }, body)),
      }, { label: "Theme" });
      const d = await r.json().catch(() => ({}));
      if (!r.ok || !d.ok) { say(d.detail || "That did not work.", true); return; }
      if (d.drawn === false) { say(d.detail, true); return; }
      keep({ description, fields: d.fields || kept.fields, said: d.drawn ? "The emblem was drawn." : "A new draft is ready. Look at it, then Apply or Discard it." });
      location.reload();
    } catch (e) {
      say(e && e.name === "AbortError" ? "Stopped." : "The server did not answer.", !(e && e.name === "AbortError"));
    } finally {
      busy(false);
      running = null;
    }
  }

  // the editor's own listener runs first and saves a change that is still waiting, then sends the form again
  form.addEventListener("submit", (e) => {
    e.preventDefault();
    const change = e.submitter && e.submitter.dataset.change;
    const draw = e.submitter && e.submitter.dataset.draw;
    keep({ said: "" });
    ask(change ? { change, fields: kept.fields } : draw ? { draw: true } : {});
  });
  stop.addEventListener("click", () => { if (running) running.abort(); });
})();
