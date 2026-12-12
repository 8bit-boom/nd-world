// The Campaign Room's "open in a new browser window" / "full screen on this page" buttons: the pure part (places, what is saved, Esc, the address).
const { test } = require('node:test');
const assert = require('node:assert/strict');
const rw = require('../../../static/js/room-window.js');

const normal = { l: 120, t: 90, w: 520, h: 560, min: false };

test('a window that goes full screen remembers its place and gets it back', () => {
  let st = rw.initial();
  assert.equal(rw.persistable(st), true);
  st = rw.enter(st, normal);
  assert.equal(st.full, true);
  assert.deepEqual(rw.fullGeo(1280, 800), { l: 0, t: 0, w: 1280, h: 800, min: false });
  const back = rw.leave(st, 1280, 800);
  assert.deepEqual(back.geo, normal);
  assert.equal(back.state.full, false);
  assert.equal(back.state.saved, null);
});

test('the full-screen place is never the one that is saved', () => {
  const st = rw.enter(rw.initial(), normal);
  assert.equal(rw.persistable(st), false, 'while full, nothing is written as the window\'s place');
  // asking again while full keeps the first place (the full-screen geometry is not taken as the "previous" one)
  const again = rw.enter(st, rw.fullGeo(1280, 800));
  assert.deepEqual(again.saved, { l: 120, t: 90, w: 520, h: 560, min: false });
  assert.equal(rw.persistable(rw.leave(st, 1280, 800).state), true);
});

test('a folded window comes back folded, and a smaller screen keeps the place inside it', () => {
  const folded = rw.enter(rw.initial(), Object.assign({}, normal, { min: true }));
  assert.equal(rw.leave(folded, 1280, 800).geo.min, true);
  const small = rw.leave(rw.enter(rw.initial(), { l: 900, t: 700, w: 520, h: 560 }), 600, 500).geo;
  assert.ok(small.l >= 0 && small.l <= 600 - 100 && small.t >= 0 && small.t <= 500 - 60);
  assert.ok(small.w <= 600 - 16 && small.h <= 500 - 16, 'it fits a phone-sized screen');
  assert.ok(small.w >= 260 && small.h >= 160);
  assert.deepEqual(rw.leave(rw.initial(), 800, 600).geo, null, 'leaving a window that is not full changes nothing');
});

test('the second button says what it does in each state', () => {
  const on = rw.fullLabels(false), off = rw.fullLabels(true);
  assert.match(on.aria, /Full screen on this page/);
  assert.match(off.aria, /Restore/);
  assert.match(off.text, /Restore/, 'a visible Restore button while full');
  assert.ok(on.title && off.title && on.text && on.aria !== off.aria);
});

test('the new-window button opens the thing\'s own page, never the embedded viewer or anything off the site', () => {
  assert.equal(rw.pageUrl({ url: '/entity/12', embed_url: '/entity/12?embed=1&w=x' }), '/entity/12');
  assert.equal(rw.pageUrl({ url: '', media: '/uploads/audio/a.mp3' }), '/uploads/audio/a.mp3');
  assert.equal(rw.pageUrl({ url: 'https://evil.test/x' }), '');
  assert.equal(rw.pageUrl({ url: '//evil.test/x' }), '');
  assert.equal(rw.pageUrl({ url: '/api/campaign-room/1' }), '');
  assert.equal(rw.pageUrl({ kind: 'note', url: '', media: '' }), '', 'a note has no page of its own');
  assert.equal(rw.pageUrl(null), '');
});

test('the new window is a window (a size), without a link back to the room', () => {
  const f = rw.popupFeatures(1920, 1080);
  assert.match(f, /popup=yes/);
  assert.match(f, /noopener/);
  assert.match(f, /noreferrer/);
  assert.match(f, /width=1280,height=900/);
  assert.match(rw.popupFeatures(390, 700), /width=480,height=630/, 'never too small to read');
});

test('Esc: the full-screen viewer first, then the top full-screen window, then (compact layout) the top window closes', () => {
  const wins = [{ id: 1, z: 9001, full: false }, { id: 2, z: 9005, full: true }, { id: 3, z: 9009, full: false }];
  assert.deepEqual(rw.escapeAction(wins, true, true), { action: 'dock' });
  assert.deepEqual(rw.escapeAction(wins, false, true), { action: 'restore', id: 2 }, 'a full-screen window is restored, not closed, even under a higher one');
  assert.deepEqual(rw.escapeAction([wins[0], wins[2]], false, true), { action: 'close', id: 3 });
  assert.equal(rw.escapeAction([wins[0], wins[2]], false, false), null, 'outside the compact layout Esc is left to the page');
  assert.equal(rw.escapeAction([], false, true), null);
});
