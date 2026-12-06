"use strict";
// "Make a map with AI", on a Location's Maps tab and (with a picker) on the Map Maker page. The chosen place(s) go to the AI (POST /api/entities/{id}/map-spec for one,
// POST /api/map-spec for several: one overview map), which answers with a room-graph; the Map Maker studio (same origin, under /cartographer/studio) lays it out as a
// PROPOSAL. You see a preview of every floor and accept it (the floors are added to a new Map Maker project, which is linked to every chosen place), ask for a change
// ("add a secret door from the cellar"), try again from scratch, or discard it. If the studio refuses a spec (a room nobody can reach ...) the complaint goes back to
// the AI for a corrected one, twice at most. What you typed is kept in this browser, and a failure offers a one-click retry.
(function () {
  const root = document.getElementById("entity-map-ai");
  if (!root) return;
  const picker = root.dataset.picker === "1"; // in the Map Maker: choose the entities first
  let chosen = picker ? [] : [{ id: root.dataset.entityId, name: root.dataset.entityName || "Location" }];
  const STUDIO = "/cartographer/studio";
  const MAX_PLACES = 8;
  const el = (tag, css, text) => { const e = document.createElement(tag); if (css) e.style.cssText = css; if (text != null) e.textContent = text; return e; };
  const BOX = "width:100%;box-sizing:border-box;background:var(--bg);border:1px solid var(--border);color:var(--text);border-radius:4px;padding:.4rem;font:inherit;font-size:.85rem";
  const BTN = "padding:.35rem .8rem;cursor:pointer;border-radius:4px;border:1px solid var(--border);background:var(--bg3);color:var(--text);font-family:inherit";
  const store = { get(k) { try { return localStorage.getItem(k); } catch (e) { return null; } }, set(k, v) { try { localStorage.setItem(k, v); } catch (e) { /* ok */ } } };

  async function json(method, url, body) {
    const r = await fetch(url, { method, credentials: "same-origin", headers: { "Content-Type": "application/json" }, body: body === undefined ? undefined : JSON.stringify(body) });
    const d = await r.json().catch(() => ({}));
    return { ok: r.ok, status: r.status, data: d };
  }
  const why = (r) => (r.data && (r.data.detail || r.data.error)) || ("HTTP " + r.status);
  const memoryKey = () => "nd_mapai:" + (picker ? "picker" : root.dataset.entityId);

  const box = el("div", "border:1px solid var(--border);border-radius:8px;padding:.8rem 1rem;margin-top:1rem;background:var(--bg2)");
  box.appendChild(el("div", "font-weight:600;margin-bottom:.2rem", "🪄 Make a map with AI"));
  box.appendChild(el("div", "font-size:.8rem;color:var(--text-dim);margin-bottom:.5rem",
    picker ? "Choose a place (or several, for one overview map). Their names, summaries, text and pictures go to the Map Maker AI. You see a preview first; nothing is added until you accept it."
      : "Sends this location's name, summary, text and pictures to the Map Maker AI. You see a preview first; nothing is added until you accept it."));

  // the entity chooser (Map Maker page only): search, tick up to 8
  let pickerBox = null;
  if (picker) {
    pickerBox = el("div", "margin-bottom:.5rem");
    const search = el("input", BOX + ";margin-bottom:.3rem"); search.type = "search"; search.placeholder = "Search places and entities…"; search.setAttribute("aria-label", "Search entities to map");
    const chips = el("div", "display:flex;flex-wrap:wrap;gap:.3rem;margin-bottom:.3rem;min-height:1.4rem");
    const list = el("div", "max-height:11rem;overflow:auto;border:1px solid var(--border);border-radius:4px;background:var(--bg)");
    let all = [];
    const drawChips = () => {
      chips.replaceChildren();
      if (!chosen.length) chips.appendChild(el("span", "font-size:.78rem;color:var(--text-dim)", "Nothing chosen yet."));
      chosen.forEach((c) => {
        const b = el("button", "padding:.1rem .5rem;border-radius:99px;border:1px solid var(--neon);background:none;color:var(--neon);font:inherit;font-size:.78rem;cursor:pointer", c.name + " ✕");
        b.type = "button"; b.title = "Take it out"; b.onclick = () => { chosen = chosen.filter((x) => x.id !== c.id); drawChips(); drawList(); };
        chips.appendChild(b);
      });
    };
    const drawList = () => {
      const q = search.value.trim().toLowerCase();
      list.replaceChildren();
      all.filter((e) => !q || String(e.name).toLowerCase().includes(q)).sort((a, b) => (a.kind === "location" ? 0 : 1) - (b.kind === "location" ? 0 : 1) || String(a.name).localeCompare(String(b.name))).slice(0, 80).forEach((e) => {
        const on = chosen.some((c) => c.id === String(e.id));
        const row = el("label", "display:flex;gap:.4rem;align-items:center;padding:.25rem .5rem;font-size:.82rem;cursor:pointer");
        const cb = el("input"); cb.type = "checkbox"; cb.checked = on;
        cb.onchange = () => {
          if (cb.checked) { if (chosen.length >= MAX_PLACES) { cb.checked = false; say("At most " + MAX_PLACES + " places in one map.", true); return; } chosen.push({ id: String(e.id), name: e.name || "Unnamed" }); }
          else chosen = chosen.filter((c) => c.id !== String(e.id));
          drawChips(); store.set(memoryKey() + ":ids", JSON.stringify(chosen));
        };
        row.append(cb, document.createTextNode((e.name || "Unnamed") + " · " + (e.kind || "entity")));
        list.appendChild(row);
      });
    };
    search.addEventListener("input", drawList);
    fetch("/api/entities/picker", { credentials: "same-origin" }).then((r) => r.json()).then((d) => {
      all = d.entities || [];
      try { const prev = JSON.parse(store.get(memoryKey() + ":ids") || "[]"); chosen = prev.filter((p) => all.some((e) => String(e.id) === p.id)).slice(0, MAX_PLACES); } catch (e) { /* none */ }
      drawChips(); drawList();
    }).catch(() => {});
    drawChips();
    pickerBox.append(search, chips, list);
    box.appendChild(pickerBox);
  }

  const notes = el("textarea", BOX + ";margin-bottom:.4rem");
  notes.rows = 2; notes.placeholder = "Anything the map should show? e.g. “a flooded cellar under the gatehouse, a secret door to the barracks”";
  const row = el("div", "display:flex;flex-wrap:wrap;gap:.6rem;align-items:center;margin-bottom:.4rem");
  const floors = el("select", BOX + ";width:auto");
  [1, 2, 3, 4].forEach((n) => { const o = el("option", "", n + (n === 1 ? " floor" : " floors")); o.value = n; floors.appendChild(o); });
  const picLabel = el("label", "font-size:.82rem;display:inline-flex;gap:.3rem;align-items:center");
  const pics = el("input"); pics.type = "checkbox"; pics.checked = true;
  picLabel.append(pics, document.createTextNode("Let the AI look at the pictures"));
  const go = el("button", BTN, "🪄 Generate map"); go.type = "button";
  row.append(floors, picLabel, go);
  try { const m = JSON.parse(store.get(memoryKey()) || "{}"); if (m.notes) notes.value = m.notes; if (m.floors) floors.value = m.floors; if (m.pics === false) pics.checked = false; } catch (e) { /* none */ }
  const remember = () => store.set(memoryKey(), JSON.stringify({ notes: notes.value, floors: +floors.value, pics: pics.checked }));
  [notes, floors, pics].forEach((n) => n.addEventListener("change", remember));
  notes.addEventListener("input", remember);

  // what is going on, step by step
  const stepsBox = el("div", "font-size:.8rem;color:var(--text-dim);margin:.3rem 0;display:none;line-height:1.5");
  const status = el("div", "font-size:.8rem;color:var(--text-dim);min-height:1.1rem");
  const out = el("div", "margin-top:.5rem");
  box.append(notes, row, stepsBox, status, out);
  root.appendChild(box);
  if (window.ndI18n) window.ndI18n.pass(box);

  let doc = null, proposal = null, accepted = false, busy = false, lastSpec = null;
  function say(msg, bad) { status.textContent = msg; status.style.color = bad ? "#ff8a7a" : "var(--text-dim)"; }
  function lock(on) { busy = on; go.disabled = on; }
  const STEPS = ["The AI designs the rooms", "The Map Maker lays them out", "The layout is checked"];
  const marks = { todo: "○", doing: "◔", done: "✓", bad: "✕" };
  const state = [];
  function steps(i, s, extra) {
    if (i == null) { stepsBox.style.display = "none"; return; }
    state[i] = s; stepsBox.style.display = "";
    stepsBox.replaceChildren();
    STEPS.forEach((t, k) => stepsBox.appendChild(el("div", k === i && s === "doing" ? "color:var(--text)" : "", (marks[state[k] || "todo"]) + " " + t + (k === i && extra ? " — " + extra : ""))));
  }
  function resetSteps() { state.length = 0; steps(null); }

  async function cleanup() {
    // a project made for a map that was never accepted is removed again, so nothing is left behind
    if (doc && proposal) { await json("DELETE", STUDIO + "/api/docs/" + doc + "/proposals/" + proposal).catch(() => {}); }
    if (doc && !accepted) { await json("DELETE", STUDIO + "/api/docs/" + doc).catch(() => {}); }
    doc = proposal = null;
  }
  const specUrl = () => (chosen.length > 1 ? "/api/map-spec" : "/api/entities/" + chosen[0].id + "/map-spec");
  const specBody = (extra) => Object.assign(chosen.length > 1 ? { entity_ids: chosen.map((c) => +c.id) } : {}, { instructions: notes.value, floors: +floors.value }, extra);
  const displayName = () => (chosen.length > 1 ? "Overview" : (chosen[0] && chosen[0].name) || "Map");

  // opts.previous + opts.refine: a revision of that spec; otherwise a new map
  async function generate(opts) {
    if (busy) return;
    if (!chosen.length) { say("Choose a place to map first.", true); return; }
    opts = opts || {};
    lock(true); out.replaceChildren(); accepted = false; resetSteps();
    await cleanup();
    let failed = "";
    try {
      steps(0, "doing", chosen.length > 1 ? "several places: a minute or two" : "a minute for a big place");
      say("");
      let r = await json("POST", specUrl(), specBody(opts.previous ? { use_images: false, previous_spec: opts.previous, refine: opts.refine } : { use_images: pics.checked && chosen.length === 1 }));
      if (!r.ok) { steps(0, "bad"); failed = why(r); throw new Error(failed); }
      steps(0, "done");
      let spec = r.data.spec;
      const sent = r.data.pictures_sent, found = r.data.pictures_found;
      steps(1, "doing");
      const created = await json("POST", STUDIO + "/api/docs", { name: (spec.name || displayName()) + " (AI)" });
      if (!created.ok || !created.data.id) { steps(1, "bad"); failed = "The Map Maker could not start a project: " + why(created); throw new Error(failed); }
      doc = created.data.id;
      let prop = null, last = "";
      for (let attempt = 0; attempt < 3; attempt++) {
        prop = await json("POST", STUDIO + "/api/docs/" + doc + "/propose", { spec, seed: Math.floor(Math.random() * 1e6) });
        if (prop.ok) break;
        last = why(prop);
        if (attempt === 2) break;
        steps(2, "doing", "the Map Maker refused it (" + last + "); asking the AI to fix it (try " + (attempt + 2) + " of 3)");
        r = await json("POST", specUrl(), specBody({ use_images: false, previous_spec: spec, complaint: last }));
        if (!r.ok) { steps(2, "bad"); failed = why(r); throw new Error(failed); }
        spec = r.data.spec;
      }
      if (!prop.ok) { steps(2, "bad"); failed = "The AI could not make a layout the Map Maker accepts: " + last; await cleanup(); throw new Error(failed); }
      steps(1, "done"); steps(2, "done");
      proposal = prop.data.id; lastSpec = spec;
      show(prop.data, spec, found ? (sent ? "The AI looked at " + sent + " picture" + (sent === 1 ? "" : "s") + "." : "") : "");
      say("");
    } catch (e) {
      say(failed || ("Something went wrong: " + e.message), true);
      const retry = el("button", BTN + ";margin-top:.4rem", "↻ Retry"); retry.type = "button";
      retry.onclick = () => generate(opts);
      out.replaceChildren(retry);
    }
    lock(false);
  }

  function reviseRow(spec, label) {
    const wrapR = el("div", "display:flex;gap:.4rem;flex-wrap:wrap;margin:.4rem 0 .2rem");
    const inp = el("input", BOX + ";flex:1 1 16rem;width:auto"); inp.placeholder = "Change something: e.g. “make the hall bigger, add a secret door from the cellar”"; inp.maxLength = 600;
    const b = el("button", BTN, label); b.type = "button";
    const go2 = () => { const t = inp.value.trim(); if (!t) { inp.focus(); return; } generate({ previous: spec, refine: t }); };
    b.onclick = go2; inp.addEventListener("keydown", (e) => { if (e.key === "Enter") { e.preventDefault(); go2(); } });
    wrapR.append(inp, b);
    return wrapR;
  }

  function show(p, spec, note) {
    out.replaceChildren();
    out.appendChild(el("div", "font-weight:600", "Proposed map: " + (p.name || spec.name || displayName())));
    if (note) out.appendChild(el("div", "font-size:.78rem;color:var(--text-dim)", note));
    const grid = el("div", "display:flex;flex-wrap:wrap;gap:.6rem;margin:.5rem 0");
    (p.floors || []).forEach((f, i) => {
      const card = el("figure", "margin:0;flex:1 1 260px;max-width:420px");
      const img = el("img", "width:100%;border:1px solid var(--border);border-radius:4px;background:#111;cursor:zoom-in");
      img.alt = "Floor " + f.name; img.loading = "lazy";
      img.src = STUDIO + "/api/docs/" + doc + "/proposals/" + proposal + "/preview?floor=" + i + "&ppc=14";
      img.addEventListener("click", () => { if (typeof openLightbox === "function") openLightbox(img.src, img.alt); });
      card.append(img, el("figcaption", "font-size:.78rem;color:var(--text-dim)", f.name + " — " + f.rooms + " rooms"));
      if ((f.problems || []).length) card.appendChild(el("div", "font-size:.74rem;color:#ffb36b", "Notes: " + f.problems.join("; ")));
      grid.appendChild(card);
    });
    out.appendChild(grid);
    out.appendChild(reviseRow(spec, "✎ Revise"));
    const act = el("div", "display:flex;gap:.5rem;flex-wrap:wrap");
    const accept = el("button", BTN + ";border-color:var(--neon);color:var(--neon)", chosen.length > 1 ? "✓ Accept and link to all " + chosen.length + " places" : "✓ Accept and link to this location"); accept.type = "button";
    const again = el("button", BTN, "↻ Start over"); again.type = "button";
    const drop = el("button", BTN, "✕ Discard"); drop.type = "button";
    accept.onclick = async () => {
      accept.disabled = true; say("Adding the floors…");
      const a = await json("POST", STUDIO + "/api/docs/" + doc + "/proposals/" + proposal + "/accept");
      if (!a.ok) { say("Could not accept: " + why(a), true); accept.disabled = false; return; }
      accepted = true;
      let okLinks = 0, bad = "";
      for (const c of chosen) {
        const l = await json("POST", "/api/entities/" + c.id + "/maps", { kind: "project", ref: doc, floor: "", label: p.name || displayName(), visible: false });
        if (l.ok) okLinks++; else bad = why(l);
      }
      const maps = document.getElementById("entity-maps");
      if (maps) maps.dispatchEvent(new CustomEvent("entity-maps-refresh"));
      document.dispatchEvent(new CustomEvent("carto-projects-refresh"));
      out.replaceChildren();
      const done = el("div", "");
      done.append(document.createTextNode(okLinks === chosen.length ? "Added and linked to " + (chosen.length === 1 ? "this location" : chosen.length + " places") + " (GM only until you let players see it). " : "Added, but " + (chosen.length - okLinks) + " link(s) failed: " + bad + ". "));
      const open = el("a", "color:var(--neon)", "Open it in the Map Maker →"); open.href = "/cartographer?project=" + encodeURIComponent(doc);
      done.appendChild(open);
      out.appendChild(done);
      const spec2 = lastSpec;
      if (spec2) {
        out.appendChild(el("div", "font-size:.78rem;color:var(--text-dim);margin-top:.5rem", "Not quite right? Describe the change and the AI makes a revised version (a new project; the first stays)."));
        out.appendChild(reviseRow(spec2, "✎ Refine"));
      }
      say("");
      doc = proposal = null;
    };
    again.onclick = () => generate();
    drop.onclick = async () => { await cleanup(); out.replaceChildren(); resetSteps(); say("Discarded."); };
    act.append(accept, again, drop);
    out.appendChild(act);
    if (window.ndI18n) window.ndI18n.pass(out);
  }
  go.onclick = () => generate();
  window.addEventListener("pagehide", () => { if (doc && !accepted) { try { navigator.sendBeacon && fetch(STUDIO + "/api/docs/" + doc, { method: "DELETE", keepalive: true, credentials: "same-origin" }); } catch (e) { /* the studio keeps an empty project */ } } });
})();
