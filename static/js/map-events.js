'use strict';

// Player side of map events (RPGMaker-style interactions): a gold "!" over every NPC or object the GM
// attached an event to; click it and a text box runs the conversation the server walks through:
// lines of dialogue, choices, skill checks (the roll is shown), items gained or handed over.
// Nothing here decides anything: it shows what the server returns and posts the answer back.
(function () {
  var NS = 'http://www.w3.org/2000/svg';
  var ctx = null;          // { slug, svg, getElements, ownPcIds, ownPcId }
  var targets = [];
  var lastFetch = 0;
  var fetching = false;
  var box = null;
  var session = null;      // { id, seq }
  var node = null;
  var busy = false;
  var lastPos = null;      // the player's own token last time we looked; null until the first look
  var touchBusy = false;
  var pendingGo = null;    // a teleport to follow once the text box is closed

  function api(method, path, body) {
    return fetch(path, {
      method: method,
      headers: { 'Content-Type': 'application/json' },
      credentials: 'same-origin',
      body: body === undefined ? undefined : JSON.stringify(body)
    }).then(function (r) {
      return r.json().catch(function () { return {}; }).then(function (data) { return { ok: r.ok, status: r.status, data: data }; });
    });
  }

  function base() { return '/api/maps/schematic/' + encodeURIComponent(ctx.slug); }

  function characterId() {
    if (ctx.ownPcId) return ctx.ownPcId;
    return (ctx.ownPcIds && ctx.ownPcIds[0]) || null;
  }

  // ---- the "!" markers ---------------------------------------------------------------------------

  function layer() {
    var g = ctx.svg.querySelector('#events-layer');
    if (!g) {
      g = document.createElementNS(NS, 'g');
      g.setAttribute('id', 'events-layer');
      ctx.svg.appendChild(g);
    }
    return g;
  }

  // Where to put the "!" on an element: its centre for a drawn area, its own spot otherwise.
  function anchor(el) {
    if (el.type === 'rect' && el.w != null) return { x: el.x + el.w / 2, y: el.y, r: 0 };
    if (el.type === 'circle' && el.cx != null) return { x: el.cx, y: el.cy - Math.max(el.rx || 0, el.ry || 0), r: 0 };
    var pts = el.points || el.pts;
    if ((el.type === 'poly' || el.type === 'path') && pts && pts.length) {
      var xs = pts.map(function (p) { return p[0]; }), ys = pts.map(function (p) { return p[1]; });
      return { x: (Math.min.apply(null, xs) + Math.max.apply(null, xs)) / 2, y: Math.min.apply(null, ys), r: 0 };
    }
    return { x: el.x, y: el.y, r: el.r || 20 };
  }

  function nearOwnToken(el) {
    var own = ctx.getElements().filter(function (e) { return e.type === 'token' && (ctx.ownPcIds || []).indexOf(e.pc_id) >= 0; })[0];
    var a = anchor(el);
    if (!own || own.x == null || a.x == null) return true;
    var reach = Math.max(120, (own.r || 20) * 4);
    return Math.hypot(own.x - a.x, own.y - a.y) <= reach + (el.type === 'rect' ? (el.w || 0) / 2 : 0);
  }

  function draw() {
    var g = layer();
    while (g.firstChild) g.removeChild(g.firstChild);
    var els = ctx.getElements();
    targets.forEach(function (t) {
      if (!t.available) return;
      var el = els.filter(function (e) { return e.id === t.element_id; })[0];
      if (!el) return;
      var a = anchor(el);
      if (a.x == null || a.y == null) return;
      var near = nearOwnToken(el);
      var mark = document.createElementNS(NS, 'g');
      mark.setAttribute('transform', 'translate(' + a.x + ',' + (a.y - a.r - 16) + ')');
      mark.setAttribute('style', 'cursor:pointer');
      mark.setAttribute('opacity', near ? '1' : '0.45');
      mark.setAttribute('role', 'button');
      mark.setAttribute('aria-label', 'Interact' + (t.label ? ' with ' + t.label : ''));
      var c = document.createElementNS(NS, 'circle');
      c.setAttribute('r', '12'); c.setAttribute('fill', '#ffc857'); c.setAttribute('stroke', '#1a1a2e'); c.setAttribute('stroke-width', '2');
      var tx = document.createElementNS(NS, 'text');
      tx.setAttribute('text-anchor', 'middle'); tx.setAttribute('dy', '0.36em');
      tx.setAttribute('font-size', '16'); tx.setAttribute('font-weight', '700'); tx.setAttribute('fill', '#1a1a2e');
      tx.setAttribute('pointer-events', 'none');
      tx.textContent = '!';
      var title = document.createElementNS(NS, 'title');
      title.textContent = (t.label ? t.label + ': ' : '') + (near ? 'Interact' : 'Move closer to interact');
      mark.appendChild(c); mark.appendChild(tx); mark.appendChild(title);
      mark.addEventListener('click', function (e) { e.stopPropagation(); start(t); });
      g.appendChild(mark);
    });
  }

  function refresh(force) {
    var now = Date.now();
    if (fetching || (!force && now - lastFetch < 4000)) return;
    fetching = true;
    api('GET', base() + '/event-targets').then(function (res) {
      fetching = false;
      lastFetch = Date.now();
      if (res.ok && res.data && Array.isArray(res.data.targets)) {
        targets = res.data.targets;
        draw();
      }
    }).catch(function () { fetching = false; });
  }

  // ---- the text box ------------------------------------------------------------------------------

  function ensureBox() {
    if (box) return box;
    box = document.createElement('div');
    box.id = 'ev-box';
    box.setAttribute('role', 'dialog');
    box.setAttribute('aria-live', 'polite');
    box.style.cssText = 'position:fixed;left:50%;bottom:1.2rem;transform:translateX(-50%);z-index:800;width:min(720px,calc(100vw - 1.4rem));' +
      'display:none;background:rgba(14,14,28,.96);border:2px solid #ffc857;border-radius:10px;padding:.8rem 1rem;color:var(--text,#eee);' +
      'font-family:var(--font);box-shadow:0 8px 30px rgba(0,0,0,.7)';
    document.body.appendChild(box);
    document.addEventListener('keydown', onKey);
    return box;
  }

  function el(tag, css, text) {
    var n = document.createElement(tag);
    if (css) n.style.cssText = css;
    if (text != null) n.textContent = text;
    return n;
  }

  function button(label, onclick, primary) {
    var b = el('button', 'text-align:left;min-height:2.1rem;padding:.35rem .8rem;border-radius:5px;cursor:pointer;font-family:var(--font);' +
      'border:1px solid ' + (primary ? '#ffc857' : 'var(--border,#444)') + ';background:var(--bg3,#222);color:' + (primary ? '#ffc857' : 'var(--text,#eee)'), label);
    b.type = 'button';
    b.addEventListener('click', onclick);
    return b;
  }

  function go(transition) {
    if (transition && transition.url) window.location.href = transition.url;
  }

  function close() {
    if (box) box.style.display = 'none';
    session = null;
    node = null;
    if (pendingGo) { var t = pendingGo; pendingGo = null; go(t); return; }
    refresh(true);
  }

  function show(errorText) {
    var b = ensureBox();
    b.textContent = '';
    b.style.display = 'block';
    if (errorText) {
      b.appendChild(el('div', 'color:#ff8888;margin-bottom:.6rem', errorText));
      b.appendChild(button('Close', close, true));
      return;
    }
    if (node && node.notes && node.notes.length) {
      var notes = el('div', 'font-size:.8rem;color:#9ad;font-style:italic;margin-bottom:.45rem');
      node.notes.forEach(function (n) { notes.appendChild(el('div', '', n)); });
      b.appendChild(notes);
    }
    if (!node || node.type === 'end') {
      b.appendChild(button('Close', close, true));
      return;
    }
    if (node.type === 'say') {
      if (node.who) b.appendChild(el('div', 'color:#ffc857;font-weight:700;margin-bottom:.2rem', node.who));
      b.appendChild(el('div', 'white-space:pre-wrap;margin-bottom:.7rem;line-height:1.45', node.text));
      var next = button('Next ▸', function () { advance({}); }, true);
      b.appendChild(next);
      next.focus();
    } else if (node.type === 'choice') {
      if (node.prompt) b.appendChild(el('div', 'margin-bottom:.5rem;line-height:1.4', node.prompt));
      var list = el('div', 'display:flex;flex-direction:column;gap:.35rem');
      node.options.forEach(function (o, i) {
        list.appendChild(button((i + 1) + '. ' + o.label, function () { advance({ choice: o.index }); }, false));
      });
      b.appendChild(list);
      if (list.firstChild) list.firstChild.focus();
    }
  }

  function onKey(e) {
    if (!box || box.style.display === 'none') return;
    if (e.key === 'Escape') { close(); return; }
    if (!node) return;
    if (node.type === 'say' && (e.key === 'Enter' || e.key === ' ')) { e.preventDefault(); advance({}); }
    if (node.type === 'choice' && /^[1-9]$/.test(e.key)) {
      var o = node.options[Number(e.key) - 1];
      if (o) { e.preventDefault(); advance({ choice: o.index }); }
    }
  }

  // ---- talking to the server ---------------------------------------------------------------------

  function take(res) {
    busy = false;
    if (!res.ok || !res.data || res.data.ok === false) {
      session = null;
      node = null;
      show((res.data && (res.data.detail || res.data.error)) || 'Nothing happens.');
      return;
    }
    node = res.data;
    session = node.type === 'end' ? null : { id: node.session, seq: node.seq };
    if (node.transition) {
      pendingGo = node.transition;
      // A conversation that only moves you: show what happened, then follow it.
      if (node.type === 'end') {
        show();
        var t = pendingGo;
        window.setTimeout(function () { if (pendingGo === t) { pendingGo = null; go(t); } }, node.notes && node.notes.length ? 1600 : 250);
        return;
      }
    }
    show();
  }

  function start(target) {
    if (busy) return;
    busy = true;
    var body = {};
    var cid = characterId();
    if (cid) body.character_id = cid;
    api('POST', base() + '/events/' + encodeURIComponent(target.element_id) + '/start', body).then(take).catch(function () {
      busy = false;
      show('Could not reach the server.');
    });
  }

  function advance(extra) {
    if (busy || !session) return;
    busy = true;
    var body = { seq: session.seq };
    if (extra.choice != null) body.choice = extra.choice;
    api('POST', base() + '/events/session/' + encodeURIComponent(session.id) + '/advance', body).then(take).catch(function () {
      busy = false;
      show('Could not reach the server.');
    });
  }

  // Walking: ask the server whether the move tripped anything. It alone knows where the triggers are.
  function checkTouch() {
    var cid = characterId();
    if (!cid || touchBusy || busy || (box && box.style.display !== 'none')) return;
    var own = ctx.getElements().filter(function (e) { return e.type === 'token' && e.pc_id === cid; })[0];
    if (!own || own.x == null) return;
    var pos = own.x + ',' + own.y;
    if (lastPos === null) { lastPos = pos; return; }   // arriving on the map is not a move
    if (pos === lastPos) return;
    lastPos = pos;
    touchBusy = true;
    api('POST', base() + '/events/touch', { character_id: cid }).then(function (res) {
      touchBusy = false;
      if (res.ok && res.data && res.data.ok !== false && res.data.triggered === false) return;
      busy = true;           // take() clears it
      take(res);
    }).catch(function () { touchBusy = false; });
  }

  window.ndMapEvents = {
    // Called after every redraw of the map with what the page knows.
    update: function (opts) {
      ctx = opts;
      if (!ctx || !ctx.svg) return;
      draw();
      refresh(false);
      checkTouch();
    },
    refresh: function () { if (ctx) refresh(true); }
  };
  window.addEventListener('nd-live', function () { if (ctx && !document.hidden) refresh(true); });
})();
