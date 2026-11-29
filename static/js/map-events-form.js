'use strict';

// The Events panel's form view: the same script as a list of steps you fill in instead of type. It edits a plain tree
// (the server turns a script into one: POST .../events/tree), writes the script text back into the panel's text box
// after every change, and so gets the same live check, test run and save as the text view. Nothing here is new
// behaviour: it is a different way to write the same steps.
(function () {
  var area = document.getElementById('events-script');
  var holder = document.getElementById('events-form');
  var textBtn = document.getElementById('events-mode-text');
  var formBtn = document.getElementById('events-mode-form');
  var checkEl = document.getElementById('events-check');
  if (!area || !holder || !textBtn || !formBtn) return;
  var slug = (location.pathname.match(/^\/maps\/schematic\/([^/]+)/) || [])[1];
  if (!slug) return;
  var tree = null;

  var SIMPLE = {
    set: 'flag_name  or  flag_name=3', add: 'counter  or  counter=-2', give: 'Item x1', take: 'Item x1', pay: '5 gp', gain: '10 gp',
    quest: 'active|complete|failed|secret Quest title', tell_gm: 'what the GM should know', spawn: 'Goblin x3', fight: 'Goblin x3',
    show: 'element id', hide: 'element id', door: 'wall-id open|close|lock|unlock', teleport: 'map-slug x y', log: 'a note for the GM log', end: ''
  };
  var KINDS = ['say', 'choice', 'check'].concat(Object.keys(SIMPLE));

  // ---- tree -> script text ----------------------------------------------------------------------

  function pad(level) { return new Array(level + 1).join('  '); }

  function gen(t) {
    var out = [];
    t.pages.forEach(function (p) {
      if (t.pages.length > 1 || (p.when && p.when.length)) out.push('page' + (p.when && p.when.length ? ' if ' + p.when.join(' and ') : ''));
      steps(p.steps, 0, out);
      out.push('');
    });
    return out.join('\n').replace(/\n+$/, '') + '\n';
  }

  function steps(list, level, out) {
    list.forEach(function (st) {
      var ind = pad(level);
      if (st.t === 'say') {
        out.push(ind + 'say ' + (st.who ? st.who + ': ' : '') + (st.text || ''));
      } else if (st.t === 'choice') {
        out.push(ind + 'choice' + (st.prompt ? ' ' + st.prompt : ''));
        st.options.forEach(function (o) {
          out.push(pad(level + 1) + 'option ' + (o.label || '') + (o.when && o.when.length ? ' if ' + o.when.join(' and ') : ''));
          steps(o.steps, level + 2, out);
        });
      } else if (st.t === 'check') {
        out.push(ind + 'check ' + (st.notation || 'd20') + ' vs ' + (st.dc || '10') + (st.label ? ' ' + st.label : ''));
        out.push(pad(level + 1) + 'success');
        steps(st.success, level + 2, out);
        out.push(pad(level + 1) + 'failure');
        steps(st.failure, level + 2, out);
      } else {
        out.push(ind + st.t + (st.arg ? ' ' + st.arg : ''));
      }
    });
  }

  function changed() {
    area.value = gen(tree);
    area.dispatchEvent(new Event('input'));   // the panel's live check runs on this
  }

  // ---- building the form --------------------------------------------------------------------------

  function el(tag, css, text) {
    var n = document.createElement(tag);
    if (css) n.style.cssText = css;
    if (text != null) n.textContent = text;
    return n;
  }

  function input(value, placeholder, width, onchange) {
    var i = el('input', 'font-size:.7rem;background:var(--bg3,#222);color:var(--text,#eee);border:1px solid var(--border,#444);border-radius:3px;width:' + width);
    i.type = 'text'; i.value = value == null ? '' : value; i.placeholder = placeholder || '';
    i.addEventListener('input', function () { onchange(i.value); changed(); });
    return i;
  }

  function mini(label, title, onclick) {
    var b = el('button', 'padding:0 .35rem;min-height:1.3rem', label);
    b.type = 'button'; b.className = 'props-mini'; b.title = title;
    b.addEventListener('click', onclick);
    return b;
  }

  function blank(kind) {
    if (kind === 'say') return { t: 'say', who: '', text: '' };
    if (kind === 'choice') return { t: 'choice', prompt: '', options: [{ label: 'Option', when: [], steps: [] }] };
    if (kind === 'check') return { t: 'check', notation: 'd20+2', dc: '12', label: '', success: [], failure: [] };
    return { t: kind, arg: '' };
  }

  function condList(list, ph, rebuild) {
    var wrap = el('span', 'display:inline-flex;gap:.2rem;align-items:center');
    wrap.appendChild(el('span', 'opacity:.7', 'if'));
    wrap.appendChild(input(list.join(' and '), ph, '9rem', function (v) {
      list.length = 0;
      v.split(' and ').forEach(function (c) { if (c.trim()) list.push(c.trim()); });
    }));
    return wrap;
  }

  function stepList(list, depth) {
    var box = el('div', 'margin-left:' + (depth ? '.7rem' : '0') + ';border-left:' + (depth ? '2px solid rgba(255,200,87,.35)' : 'none') + ';padding-left:' + (depth ? '.35rem' : '0'));
    list.forEach(function (st, idx) {
      var row = el('div', 'margin:.2rem 0;padding:.2rem;background:rgba(255,255,255,.04);border-radius:4px');
      var head = el('div', 'display:flex;flex-wrap:wrap;gap:.25rem;align-items:center');
      head.appendChild(el('b', 'color:#ffc857;min-width:3.2rem', st.t));
      if (st.t === 'say') {
        head.appendChild(input(st.who, 'Name', '5rem', function (v) { st.who = v; }));
        head.appendChild(input(st.text, 'what is said', '11rem', function (v) { st.text = v; }));
      } else if (st.t === 'choice') {
        head.appendChild(input(st.prompt, 'question', '11rem', function (v) { st.prompt = v; }));
      } else if (st.t === 'check') {
        head.appendChild(input(st.notation, 'd20+2', '4rem', function (v) { st.notation = v; }));
        head.appendChild(el('span', 'opacity:.7', 'vs'));
        head.appendChild(input(st.dc, '12', '2.5rem', function (v) { st.dc = v; }));
        head.appendChild(input(st.label, 'label', '5rem', function (v) { st.label = v; }));
      } else {
        head.appendChild(input(st.arg, SIMPLE[st.t] || '', '14rem', function (v) { st.arg = v; }));
      }
      head.appendChild(mini('↑', 'Move up', function () { if (idx > 0) { list.splice(idx - 1, 0, list.splice(idx, 1)[0]); changed(); render(); } }));
      head.appendChild(mini('↓', 'Move down', function () { if (idx < list.length - 1) { list.splice(idx + 1, 0, list.splice(idx, 1)[0]); changed(); render(); } }));
      head.appendChild(mini('✕', 'Remove this step', function () { list.splice(idx, 1); changed(); render(); }));
      row.appendChild(head);
      if (st.t === 'choice') {
        st.options.forEach(function (o, oi) {
          var ob = el('div', 'margin:.2rem 0 0 .4rem');
          var oh = el('div', 'display:flex;flex-wrap:wrap;gap:.25rem;align-items:center');
          oh.appendChild(el('span', 'color:#9ad', 'option'));
          oh.appendChild(input(o.label, 'what the player picks', '9rem', function (v) { o.label = v; }));
          oh.appendChild(condList(o.when, 'has:Key', render));
          if (st.options.length > 1) oh.appendChild(mini('✕', 'Remove this option', function () { st.options.splice(oi, 1); changed(); render(); }));
          ob.appendChild(oh);
          ob.appendChild(stepList(o.steps, depth + 1));
          row.appendChild(ob);
        });
        if (st.options.length < 8) row.appendChild(mini('+ option', 'Add an option', function () { st.options.push({ label: 'Option', when: [], steps: [] }); changed(); render(); }));
      } else if (st.t === 'check') {
        [['success', st.success], ['failure', st.failure]].forEach(function (pair) {
          var cb = el('div', 'margin:.2rem 0 0 .4rem');
          cb.appendChild(el('span', 'color:' + (pair[0] === 'success' ? '#7fd88a' : '#ff8a7a'), 'if ' + pair[0]));
          cb.appendChild(stepList(pair[1], depth + 1));
          row.appendChild(cb);
        });
      }
      box.appendChild(row);
    });
    // add a step
    var add = el('div', 'display:flex;gap:.25rem;margin:.2rem 0');
    var sel = el('select', 'font-size:.68rem;max-width:7rem');
    KINDS.forEach(function (k) { var o = el('option', '', k); o.value = k; sel.appendChild(o); });
    add.appendChild(sel);
    add.appendChild(mini('+ step', 'Add this kind of step', function () { list.push(blank(sel.value)); changed(); render(); }));
    box.appendChild(add);
    return box;
  }

  function render() {
    holder.textContent = '';
    if (!tree) return;
    tree.pages.forEach(function (p, pi) {
      var pb = el('div', 'border:1px solid var(--border,#444);border-radius:5px;padding:.3rem;margin:.3rem 0');
      var ph = el('div', 'display:flex;gap:.3rem;align-items:center;flex-wrap:wrap');
      ph.appendChild(el('b', '', 'Page ' + (pi + 1)));
      ph.appendChild(condList(p.when, 'flag:met_guard', render));
      if (tree.pages.length > 1) ph.appendChild(mini('✕ page', 'Remove this page', function () { tree.pages.splice(pi, 1); changed(); render(); }));
      pb.appendChild(ph);
      pb.appendChild(stepList(p.steps, 0));
      holder.appendChild(pb);
    });
    if (tree.pages.length < 12) holder.appendChild(mini('+ page', 'Add a page that replaces the default one while its condition holds', function () {
      tree.pages.push({ when: ['flag:flag_name'], steps: [blank('say')] }); changed(); render();
    }));
  }

  // ---- switching views ----------------------------------------------------------------------------

  function showText() {
    holder.style.display = 'none';
    area.style.display = '';
    textBtn.disabled = true; formBtn.disabled = area.disabled;
    tree = null;
  }

  function showForm() {
    var script = area.value.trim() ? area.value : 'say Name: Hello there.\n';
    fetch('/api/maps/schematic/' + encodeURIComponent(slug) + '/events/tree', {
      method: 'POST', headers: { 'Content-Type': 'application/json' }, credentials: 'same-origin', body: JSON.stringify({ script: script })
    }).then(function (r) { return r.json().then(function (d) { return { ok: r.ok, data: d }; }); }).then(function (res) {
      if (!res.ok) {
        checkEl.style.color = '#ff7766';
        checkEl.textContent = (res.data.detail || 'Fix the script first') + '  (the form needs a script that checks out)';
        return;
      }
      tree = res.data.tree;
      area.style.display = 'none';
      holder.style.display = 'block';
      textBtn.disabled = false; formBtn.disabled = true;
      render();
    }).catch(function () { checkEl.textContent = 'Could not open the form'; });
  }

  textBtn.addEventListener('click', showText);
  formBtn.addEventListener('click', showForm);
  // Picking another element loads its script into the text box: go back to the text view for it.
  area.addEventListener('events-filled', showText);
  showText();
})();
