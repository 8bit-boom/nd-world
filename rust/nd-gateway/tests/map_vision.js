// Line of sight, light and the physics tick's client copy: the rules the fog, the lights and the movement checks share.
// Run from the repository root: node --test rust/nd-gateway/tests/*.js
const { test } = require('node:test');
const assert = require('node:assert/strict');
const vision = require('../../../static/js/map-vision.js');
const physics = require('../../../static/js/schematic-physics.js');

const wall = (x1, y1, x2, y2, extra) => Object.assign({ x1, y1, x2, y2, kind: 'wall', state: 'closed' }, extra || {});
const area = (poly) => {
  let s = 0;
  for (let i = 0; i < poly.length; i++) { const a = poly[i], b = poly[(i + 1) % poly.length]; s += a[0] * b[1] - b[0] * a[1]; }
  return Math.abs(s / 2);
};
const bounds = { x0: 0, y0: 0, x1: 400, y1: 400 };
const see = (origin, walls, range) => area(vision.visibilityPolygon(origin, walls, { range: range || 150, bounds }));

test('a wall stops sight, a door only while it is closed, a window never does', () => {
  const rule = (kind, state) => vision.blocksSight({ kind, state });
  assert.equal(rule('wall', 'closed'), true);
  assert.equal(rule('secret', 'closed'), true);
  assert.equal(rule('door', 'closed'), true);
  assert.equal(rule('door', 'open'), false);
  assert.equal(rule('door', 'broken'), false);
  assert.equal(rule('window', 'closed'), false);
  // movement: a window still stops a body, an open or broken door does not
  assert.equal(vision.blocksMove({ kind: 'window', state: 'closed' }), true);
  assert.equal(vision.blocksMove({ kind: 'door', state: 'open' }), false);
  assert.equal(vision.blocksMove({ kind: 'door', state: 'broken' }), false);
});

test('opening a door lets sight through it', () => {
  const closed = [wall(0, 100, 400, 100, { kind: 'door', state: 'closed' })];
  const open = [wall(0, 100, 400, 100, { kind: 'door', state: 'open' })];
  assert.equal(vision.canSee([200, 50], [200, 150], closed), false);
  assert.equal(vision.canSee([200, 50], [200, 150], open), true);
  assert.ok(see([200, 50], open) > see([200, 50], closed) * 1.5, 'the open door shows the other side');
});

test('a light or a token exactly on a wall still sees, on both sides', () => {
  const walls = [wall(0, 100, 400, 100), wall(0, 0, 400, 0)];
  const off = see([200, 50], walls);                    // between the two walls
  const onWall = see([200, 100], walls);                // a torch set exactly on the lower wall
  const atEnd = see([400, 100], walls);                 // on the end point of a wall
  assert.ok(off > 20000, 'baseline: a room sees');
  assert.ok(onWall > 20000, `a light on a wall must not go dark (area ${onWall})`);
  assert.ok(atEnd > 5000, `nor one at a wall's end (area ${atEnd})`);
  // it is not blind to *other* walls: the wall at y=0 still shadows what is behind it
  const poly = vision.visibilityPolygon([200, 100], walls, { range: 150, bounds });
  assert.ok(poly.every((p) => p[1] >= -1e-6), 'nothing leaks past the far wall');
});

test('walls cut a light short and the round view stays inside its range', () => {
  const free = vision.visibilityPolygon([200, 200], [], { range: 100, bounds });
  assert.ok(free.every((p) => Math.hypot(p[0] - 200, p[1] - 200) <= 100.001));
  assert.ok(area(free) > 0.95 * Math.PI * 100 * 100, 'a round view of radius 100 (64-gon)');
  const shadowed = see([200, 200], [wall(150, 150, 250, 150)], 100);
  assert.ok(shadowed < area(free) - 3000, 'a wall above takes a chunk away');
});

test('the client copy of the physics tick never makes or loses material', () => {
  const star = (n) => {
    const nodes = [{ id: '0' }], edges = [];
    for (let i = 1; i <= n; i++) { nodes.push({ id: String(i) }); edges.push({ a: '0', b: String(i), open: true }); }
    return { nodes, edges };
  };
  const rooms = { 0: { water: 4 } };
  for (let i = 1; i <= 6; i++) rooms[i] = { water: 0 };
  let state = { enabled: true, rooms, graph: star(6) };
  for (let step = 0; step < 8; step++) {
    state = physics.tickState(state, 1);
    const sum = Object.values(state.rooms).reduce((n, r) => n + r.water, 0);
    assert.equal(sum, 4, `step ${step}: water is conserved`);
  }
});
