// Which pages the Campaign Room can pin, from their addresses.
const { test } = require('node:test');
const assert = require('node:assert/strict');
const { targetOf } = require('../../../static/js/campaign-pin.js');
const O = 'http://x.test';

test('addresses of pinnable things', () => {
  assert.deepEqual(targetOf('/entity/12', O), { kind: 'entity', ref: '12' });
  assert.deepEqual(targetOf('/entity/12?embed=1', O), { kind: 'entity', ref: '12' });
  assert.deepEqual(targetOf('/quests/5', O), { kind: 'quest', ref: '5' });
  assert.deepEqual(targetOf('/parties/3/', O), { kind: 'party', ref: '3' });
  assert.deepEqual(targetOf('/combat/9', O), { kind: 'fight', ref: '9' });
  assert.deepEqual(targetOf('/pages/2', O), { kind: 'page', ref: '2' });
  assert.deepEqual(targetOf('/maps/schematic/tavern-floor/view', O), { kind: 'schematic', ref: 'tavern-floor' });
  assert.deepEqual(targetOf('/maps/city', O), { kind: 'map', ref: 'city' });
  assert.deepEqual(targetOf('/cartographer?project=abc123', O), { kind: 'project', ref: 'abc123' });
});

test('everything else, and other sites, are not pinnable', () => {
  for (const h of ['/', '/maps/new', '/maps/schematic', '/quests', '/quests/new', '/entity/abc', '/cartographer', 'https://evil.test/entity/1', '//evil.test/entity/1']) assert.equal(targetOf(h, O), null, h);
});

test('the pin script remembers the campaign per world and posts without an id when none is known', () => {
  const { itemsUrl, campaignKey } = require('../../../static/js/campaign-pin.js');
  assert.equal(itemsUrl('7'), '/api/campaign-room/7/items');
  assert.equal(itemsUrl(''), '/api/campaign-room/items');
  assert.equal(campaignKey('yorm'), 'nd_campaign_id:yorm');
});
