// The text right-click menu: the browser's own menu stays one key away, and the menu has the everyday editing and AI actions.
const test = require('node:test');
const assert = require('node:assert');
const fs = require('fs');
const src = fs.readFileSync('static/js/text-format-toolbar.js', 'utf8');

test('Shift flips between our menu and the browser menu, and it can be made the default', () => {
  assert.match(src, /_ndFmtPref\("menu", "custom"\) === "custom"\) !== !!e\.shiftKey/);
  // every contextmenu handler asks first
  const handlers = src.match(/addEventListener\("contextmenu"[\s\S]{0,200}/g) || [];
  assert.equal(handlers.length, 2);
  handlers.forEach((h) => assert.match(h, /_ndFmtWantCustom\(e\)/));
});

test('the selection bubble can be switched off', () => {
  assert.equal((src.match(/_ndFmtWantBubble\(\)/g) || []).length >= 3, true);
});

test('the menu offers editing, case, link, translate and ask actions', () => {
  for (const label of ['✂ Cut', '📥 Paste', '▦ Select all', '🔤 Change case', 'Link to a page', '🌐 Translate', 'Ask the Workbench', 'Ask the AI chat', 'Menu options']) {
    assert.ok(src.includes(label), label);
  }
  assert.match(src, /ArrowDown/);
});
