"use strict";
// A Location's Maps tab: "Make a map with AI". The location's name, summary, text and pictures go to the AI (POST /api/entities/{id}/map-spec), which answers
// with a room-graph; the Map Maker studio (same origin, under /cartographer/studio) lays it out as a PROPOSAL. You see a preview of every floor and
// accept it (the floors are added to a new Map Maker project, which is linked to this Location), try again with a new idea, or discard it.
// If the studio refuses a spec (a room nobody can reach ...) the complaint goes back to the AI for a corrected one, twice at most.
(function () {
  const root = document.getElementById("entity-map-ai");
  if (!root) return;
  let id = root.dataset.entityId, name = root.dataset.entityName || "Location";
  const picker = root.dataset.picker === "1"; // in the Map Maker: choose any entity first
  const STUDIO = "/cartographer/studio";
  const t = (s) => (window.ndI18n ? window.ndI18n.t(s) : s);
  const el = (tag, css, text) => { const e = document.createElement(tag); if (css) e.style.cssText = css; if (text != null) e.textContent = text; return e; };
  const BOX = "width:100%;box-sizing:border-box;background:var(--bg);border:1px solid var(--border);color:var(--text);border-radius:4px;padding:.4rem;font:inherit;font-size:.85rem";
  const BTN = "padding:.35rem .8rem;cursor:pointer;border-radius:4px;border:1px solid var(--border);background:var(--bg3);color:var(--text);font-family:inherit";

  async function json(method, url, body) {
    const r = await fetch(url, { method, credentials: "same-origin", headers: { "Content-Type": "application/json" }, body: body === undefined ? undefined : JSON.stringify(body) });
    const d = await r.json().catch(() => ({}));
    return { ok: r.ok, status: r.status, data: d };
  }
  const why = (r) => (r.data && (r.data.detail || r.data.error)) || ("HTTP " + r.status);

  const box = el("div", "border:1px solid var(--border);border-radius:8px;padding:.8rem 1rem;margin-top:1rem;background:var(--bg2)");
  box.appendChild(el("div", "font-weight:600;margin-bottom:.2rem", "🪄 Make a map with AI"));
  box.appendChild(el("div", "font-size:.8rem;color:var(--text-dim);margin-bottom:.5rem",
    "Sends this location's name, summary, text and pictures to the Map Maker AI. You see a preview first; nothing is added until you accept it."));
  let pick = null;
  if (picker) {
    pick = el("select", BOX + ";margin-bottom:.4rem"); pick.setAttribute("aria-label", "Entity to map");
    const o = el("option", "", "Choose the location or entity to map…"); o.value = ""; pick.appendChild(o);
    fetch("/api/entities/picker", { credentials: "same-origin" }).then((r) => r.json()).then((d) => {
      (d.entities || []).slice().sort((a, b) => (a.kind === "location" ? 0 : 1) - (b.kind === "location" ? 0 : 1) || String(a.name).localeCompare(String(b.name))).forEach((e) => {
        const op = el("option", "", (e.name || "Unnamed") + " · " + (e.kind || "entity")); op.value = e.id; op.dataset.name = e.name || ""; pick.appendChild(op);
      });
    }).catch(() => {});
    pick.onchange = () => { id = pick.value; name = (pick.selectedOptions[0] && pick.selectedOptions[0].dataset.name) || "Location"; out.replaceChildren(); say(""); };
    box.appendChild(pick);
  }
  const notes = el("textarea", BOX + ";margin-bottom:.4rem");
  notes.rows = 2; notes.placeholder = "Anything the map should show? e.g. “a flooded cellar under the gatehouse, a secret door to the barracks”";
  const row = el("div", "display:flex;flex-wrap:wrap;gap:.6rem;align-items:center;margin-bottom:.4rem");
  const floors = el("select", BOX + ";width:auto");
  [1, 2, 3, 4].forEach((n) => { const o = el("option", "", n + (n === 1 ? " floor" : " floors")); o.value = n; floors.appendChild(o); });
  const picLabel = el("label", "font-size:.82rem;display:inline-flex;gap:.3rem;align-items:center");
  const pics = el("input"); pics.type = "checkbox"; pics.checked = true;
  picLabel.append(pics, document.createTextNode("Let the AI look at this location's pictures"));
  const go = el("button", BTN, "🪄 Generate map"); go.type = "button";
  row.append(floors, picLabel, go);
  const status = el("div", "font-size:.8rem;color:var(--text-dim);min-height:1.1rem");
  const out = el("div", "margin-top:.5rem");
  box.append(notes, row, status, out);
  root.appendChild(box);
  if (window.ndI18n) window.ndI18n.pass(box);

  let doc = null, proposal = null;
  let busy = false;
  function say(msg, bad) { status.textContent = msg; status.style.color = bad ? "#ff8a7a" : "var(--text-dim)"; }
  function lock(on) { busy = on; go.disabled = on; }

  async function cleanup() {
    // a project made for a map that was never accepted is removed again, so nothing is left behind
    if (doc && proposal) { await json("DELETE", STUDIO + "/api/docs/" + doc + "/proposals/" + proposal).catch(() => {}); }
    if (doc && !accepted) { await json("DELETE", STUDIO + "/api/docs/" + doc).catch(() => {}); }
    doc = proposal = null;
  }
  let accepted = false;

  async function generate() {
    if (busy) return;
    if (picker && !id) { say("Choose the entity to map first.", true); return; }
    lock(true); out.replaceChildren(); accepted = false;
    await cleanup();
    try {
      say("Asking the AI to design the map… (a minute for a big place)");
      let r = await json("POST", "/api/entities/" + id + "/map-spec", { instructions: notes.value, floors: +floors.value, use_images: pics.checked });
      if (!r.ok) { say(why(r), true); return lock(false); }
      let spec = r.data.spec;
      const sent = r.data.pictures_sent, found = r.data.pictures_found;
      const created = await json("POST", STUDIO + "/api/docs", { name: (spec.name || name) + " (AI)" });
      if (!created.ok || !created.data.id) { say("The Map Maker could not start a project: " + why(created), true); return lock(false); }
      doc = created.data.id;
      let prop = null, last = "";
      for (let attempt = 0; attempt < 3; attempt++) {
        prop = await json("POST", STUDIO + "/api/docs/" + doc + "/propose", { spec, seed: Math.floor(Math.random() * 1e6) });
        if (prop.ok) break;
        last = why(prop);
        if (attempt === 2) break;
        say("The Map Maker refused that layout (" + last + "). Asking the AI to fix it…");
        r = await json("POST", "/api/entities/" + id + "/map-spec", { instructions: notes.value, floors: +floors.value, use_images: false, previous_spec: spec, complaint: last });
        if (!r.ok) { say(why(r), true); return lock(false); }
        spec = r.data.spec;
      }
      if (!prop.ok) { say("The AI could not make a layout the Map Maker accepts: " + last + ". Try again or add detail.", true); await cleanup(); return lock(false); }
      proposal = prop.data.id;
      show(prop.data, spec, found ? (sent ? "The AI looked at " + sent + " picture" + (sent === 1 ? "" : "s") + "." : "") : "");
      say("");
    } catch (e) {
      say("Something went wrong: " + e.message, true);
    }
    lock(false);
  }

  function show(p, spec, note) {
    out.replaceChildren();
    out.appendChild(el("div", "font-weight:600", "Proposed map: " + (p.name || spec.name || name)));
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
    const act = el("div", "display:flex;gap:.5rem;flex-wrap:wrap");
    const accept = el("button", BTN + ";border-color:var(--neon);color:var(--neon)", "✓ Accept and link to this location"); accept.type = "button";
    const again = el("button", BTN, "↻ Try again"); again.type = "button";
    const drop = el("button", BTN, "✕ Discard"); drop.type = "button";
    accept.onclick = async () => {
      accept.disabled = true; say("Adding the floors…");
      const a = await json("POST", STUDIO + "/api/docs/" + doc + "/proposals/" + proposal + "/accept");
      if (!a.ok) { say("Could not accept: " + why(a), true); accept.disabled = false; return; }
      accepted = true;
      const l = await json("POST", "/api/entities/" + id + "/maps", { kind: "project", ref: doc, floor: "", label: p.name || name, visible: false });
      const maps = document.getElementById("entity-maps");
      if (maps) maps.dispatchEvent(new CustomEvent("entity-maps-refresh"));
      out.replaceChildren();
      const done = el("div", "");
      done.append(document.createTextNode(l.ok ? "Added and linked (GM only until you let players see it). " : "Added, but linking failed: " + why(l) + ". "));
      const open = el("a", "color:var(--neon)", "Open it in the Map Maker →"); open.href = "/cartographer?project=" + encodeURIComponent(doc);
      done.appendChild(open);
      out.appendChild(done);
      say("");
      doc = proposal = null;
    };
    again.onclick = () => generate();
    drop.onclick = async () => { await cleanup(); out.replaceChildren(); say("Discarded."); };
    act.append(accept, again, drop);
    out.appendChild(act);
    if (window.ndI18n) window.ndI18n.pass(out);
  }
  go.onclick = generate;
  window.addEventListener("pagehide", () => { if (doc && !accepted) { try { navigator.sendBeacon && fetch(STUDIO + "/api/docs/" + doc, { method: "DELETE", keepalive: true, credentials: "same-origin" }); } catch (e) { /* the studio keeps an empty project */ } } });
})();
