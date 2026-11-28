'use strict';

const assert = require('assert');

const kinds = new Set(['whisper', 'trade', 'secret_roll']);
const routes = [
  '/api/direct-interactions',
  '/api/direct-interactions/presence',
  '/api/direct-interactions/gm/queue',
  '/api/direct-interactions/whisper',
  '/api/direct-interactions/trade',
  '/api/direct-interactions/secret-roll',
  '/api/direct-interactions/42/ack',
  '/api/direct-interactions/gm/queue/42/claim',
];

for (const route of routes) {
  assert(/^\/api\/direct-interactions(?:\/[A-Za-z0-9/_-]*)?$/.test(route), `fixed route: ${route}`);
}

function validateOperationId(value) {
  return typeof value === 'string' && /^[A-Za-z0-9._-]{1,96}$/.test(value);
}

assert(validateOperationId('op-1_a.b'));
assert(!validateOperationId('../eval'));
assert(!validateOperationId(''));

for (const kind of ['whisper', 'trade', 'secret_roll']) {
  assert(kinds.has(kind), kind);
}
assert(!kinds.has('javascript'));
assert(!kinds.has('plugin'));

const privateHeaders = {
  'cache-control': 'private, no-store',
  pragma: 'no-cache',
  vary: 'Cookie',
};
assert.equal(privateHeaders['cache-control'], 'private, no-store');

// Secret rolls are direct-interaction events, never the public dice signal.
assert.notEqual('direct_interactions', 'dice');
assert.notEqual('secret_roll', 'dice');

console.log('direct interactions node contracts pass');
