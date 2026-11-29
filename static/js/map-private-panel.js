'use strict';

// A side drawer on the map pages that opens the Direct Interactions page (whispers, trades, secret
// rolls, presence, the GM queue) beside the map, so none of it needs a trip to another page.
(function () {
  var buttons = document.querySelectorAll('[data-map-private]');
  if (!buttons.length) return;

  var panel = null;
  var frame = null;

  function build() {
    panel = document.createElement('aside');
    panel.id = 'map-private-panel';
    panel.setAttribute('aria-label', 'Private interactions');
    panel.style.cssText = 'position:fixed;top:0;right:0;bottom:0;z-index:900;width:min(440px,100vw);display:none;' +
      'flex-direction:column;background:var(--bg2,#1a1a2e);border-left:1px solid var(--border,#333);' +
      'box-shadow:-6px 0 24px rgba(0,0,0,.55)';
    var bar = document.createElement('div');
    bar.style.cssText = 'display:flex;align-items:center;justify-content:space-between;gap:.5rem;padding:.45rem .7rem;' +
      'border-bottom:1px solid var(--border,#333);font-family:var(--font)';
    var title = document.createElement('strong');
    title.textContent = '💬 Private';
    title.style.color = 'var(--neon,#00f0ff)';
    var close = document.createElement('button');
    close.type = 'button';
    close.textContent = '✕';
    close.setAttribute('aria-label', 'Close private interactions');
    close.style.cssText = 'min-width:2rem;min-height:2rem;background:var(--bg3,#222);border:1px solid var(--border,#333);' +
      'color:var(--text,#eee);border-radius:4px;cursor:pointer';
    close.addEventListener('click', hide);
    bar.appendChild(title);
    bar.appendChild(close);
    frame = document.createElement('iframe');
    frame.title = 'Private interactions';
    frame.style.cssText = 'flex:1;min-height:0;width:100%;border:0;background:var(--bg,#0f0f1a)';
    panel.appendChild(bar);
    panel.appendChild(frame);
    document.body.appendChild(panel);
  }

  function setPressed(on) {
    Array.prototype.forEach.call(buttons, function (b) { b.setAttribute('aria-pressed', on ? 'true' : 'false'); });
  }

  function show() {
    if (!panel) build();
    // Load the page the first time only: it keeps its own polling and form state while the drawer is closed.
    if (!frame.getAttribute('src')) frame.setAttribute('src', '/direct-interactions?embed=1');
    panel.style.display = 'flex';
    setPressed(true);
  }

  function hide() {
    if (panel) panel.style.display = 'none';
    setPressed(false);
  }

  function toggle() {
    if (panel && panel.style.display !== 'none') hide(); else show();
  }

  Array.prototype.forEach.call(buttons, function (b) { b.addEventListener('click', toggle); });
  document.addEventListener('keydown', function (e) {
    if (e.key === 'Escape' && panel && panel.style.display !== 'none') hide();
  });
  window.ndMapPrivate = { show: show, hide: hide, toggle: toggle };
})();
