"use strict";
// The Entities tab's "Add a note" (docs/WORKBENCH_NOTES.md): pick any entry, write a note or have the model write it from a short instruction, add it, undo.
// A note is only ever added (rust/nd-gateway/src/world_workbench/notes.rs); what the GM typed is put into the page as text, never as HTML.
(function (root) {
  // the model's text goes under what is already in the box, never over it; a text it wrote before and nobody touched is replaced
  function merged(now, written, last) {
    const have = String(now || "").trim();
    return !have || have === String(last || "").trim() ? written : have + "\n\n" + written;
  }
  const api = { merged };
  if (typeof module !== "undefined" && module.exports) { module.exports = api; return; }
  root.wbEntNotes = api;

  const $ = (id) => document.getElementById(id);
  const t = (s, vars) => String(root.ndI18n ? root.ndI18n.t(s) : s).replace(/\{(\w+)\}/g, (m, k) => (vars && vars[k] != null ? vars[k] : m));
  let pid = 0, entry = null, change = 0, lastWritten = "", searchSeq = 0, timer = null, busy = false, wired = false;

  async function call(method, path, body) {
    try {
      const r = await fetch("/api/ai/projects/" + pid + path, { method, credentials: "same-origin", headers: body ? { "Content-Type": "application/json" } : {}, body: body ? JSON.stringify(body) : undefined });
      return { status: r.status, ok: r.ok, data: await r.json().catch(() => ({})) };
    } catch (e) { return { status: 0, ok: false, data: {} }; }
  }
  const say = (text) => { $("wb-note-msg").textContent = text; };
  const why = (r, fallback) => t((r.data && typeof r.data.detail === "string" && r.data.detail) || fallback);

  function draw() {
    $("wb-note-chosen").hidden = !entry;
    $("wb-note-chosen-name").textContent = entry ? entry.name : "";
    $("wb-note-add").disabled = busy || !entry || !$("wb-note-text").value.trim();
    $("wb-note-write").disabled = busy || !entry || !$("wb-note-instruction").value.trim();
    $("wb-note-undo").hidden = !change;
  }

  async function search() {
    const mine = ++searchSeq, p = pid, q = $("wb-note-search").value.trim();
    const box = $("wb-note-found");
    if (!q) { box.replaceChildren(); return; }
    const r = await call("GET", "/tag-entities?q=" + encodeURIComponent(q));
    if (mine !== searchSeq || p !== pid) return;
    const found = (r.ok && r.data.entities) || [];
    box.replaceChildren(...found.map((e) => {
      const b = document.createElement("button");
      b.type = "button"; b.className = "new-chat-btn"; b.dataset.entity = e.id; b.setAttribute("data-i18n-skip", "");
      b.textContent = e.name + (e.alias ? " (" + e.alias + ")" : "") + " · " + e.kind;
      b.onclick = () => choose(e);
      return b;
    }));
    if (!found.length) { const none = document.createElement("p"); none.className = "wb-sub"; none.textContent = t(r.ok ? "No entity found." : why(r, "Could not search")); box.appendChild(none); }
  }
  function choose(e) {
    entry = { id: e.id, name: e.name };
    change = 0; lastWritten = "";
    searchSeq++;
    $("wb-note-search").value = "";
    $("wb-note-found").replaceChildren();
    say("");
    draw();
    $("wb-note-text").focus();
  }

  async function write() {
    const p = pid, who = entry && entry.id;
    busy = true; draw(); say(t("The model is writing…"));
    const r = await call("POST", "/notes/write", { entity_id: who, instruction: $("wb-note-instruction").value.trim(), visible_to_players: $("wb-note-visible").checked });
    busy = false;
    if (p !== pid || !entry || entry.id !== who) { draw(); return; }
    if (!r.ok) say(why(r, "The model did not answer."));
    else {
      $("wb-note-text").value = merged($("wb-note-text").value, r.data.text, lastWritten);
      lastWritten = r.data.text;
      say((r.data.warnings || []).length ? t(r.data.warnings[0]) : t("Read the note, change what you like, then add it."));
    }
    draw();
  }

  async function add(sure) {
    const p = pid, who = entry && entry.id;
    const body = { entity_id: who, text: $("wb-note-text").value, visible_to_players: $("wb-note-visible").checked, op_id: "n" + Date.now().toString(36) + Math.random().toString(36).slice(2, 8), confirm_hidden: sure || undefined };
    busy = true; draw(); say("");
    const r = await call("POST", "/notes/add", body);
    busy = false;
    if (p !== pid) return;
    if (r.status === 409 && r.data.needs_confirm) { draw(); if (root.confirm(why(r, "") + "\n\n" + t("Add it anyway?"))) await add(true); return; }
    if (!r.ok) say(why(r, "The note could not be added."));
    else if (r.data.skipped) say(t("{name} already has this note.", { name: r.data.name }));
    else {
      change = r.data.change_id;
      $("wb-note-text").value = ""; $("wb-note-instruction").value = ""; lastWritten = "";
      say(t(r.data.visible_to_players ? "Note added to {name}. Players can see it." : "Note added to {name} (GM only).", { name: r.data.name }));
      changed();
    }
    draw();
  }

  async function undo() {
    const p = pid, cid = change;
    busy = true; draw();
    let r = await call("POST", "/changes/" + cid + "/undo", {});
    if (r.status === 409 && root.confirm(why(r, "Could not undo") + "\n\n" + t("Delete the note anyway?"))) r = await call("POST", "/changes/" + cid + "/undo", { force: true });
    busy = false;
    if (p !== pid) return;
    if (r.ok) { change = 0; say(t("Undone.")); changed(); } else say(why(r, "Could not undo"));
    draw();
  }

  // Review drafts lists the note too
  function changed() { if (root.wbInvalidatePanelData) root.wbInvalidatePanelData("changes"); }

  function open(on) {
    $("wb-note").hidden = !on;
    $("wb-ent-note").setAttribute("aria-expanded", String(on));
    if (on) { draw(); (entry ? $("wb-note-text") : $("wb-note-search")).focus(); }
  }
  function wire() {
    if (wired || !$("wb-ent-note")) return;
    wired = true;
    $("wb-ent-note").onclick = () => open($("wb-note").hidden);
    $("wb-note-search").addEventListener("input", () => { clearTimeout(timer); timer = setTimeout(search, 250); });
    $("wb-note-text").addEventListener("input", () => { say(""); draw(); });
    $("wb-note-instruction").addEventListener("input", draw);
    $("wb-note-write").onclick = write;
    $("wb-note-add").onclick = () => add(false);
    $("wb-note-undo").onclick = undo;
  }
  // a project was chosen
  api.load = function (id) {
    wire();
    if (!wired || id === pid) return;
    pid = id; entry = null; change = 0; lastWritten = ""; searchSeq++;
    ["wb-note-search", "wb-note-text", "wb-note-instruction"].forEach((x) => { $(x).value = ""; });
    $("wb-note-visible").checked = false;
    $("wb-note-found").replaceChildren();
    say("");
    open(false);
  };
})(typeof window !== "undefined" ? window : globalThis);
