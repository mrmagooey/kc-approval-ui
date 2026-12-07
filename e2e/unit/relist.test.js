const test = require('node:test');
const assert = require('node:assert/strict');
const L = require('../../crates/kc-approval-ui/ui/relist.js');

const pending = (id) => ({ id, status: 'pending' });

test('a complete or snapshot list removes the cards it does not mention', () => {
  const plan = L.planApply(['a', 'b', 'c'], [pending('b'), { id: 'z', status: 'approved' }], true);
  assert.deepEqual(plan.remove, ['a', 'c']);
  assert.deepEqual(plan.upsert, [pending('b')]);
});

test('a snapshot that is not authoritative only adds and updates', () => {
  const plan = L.planApply(['a', 'gone'], [pending('a'), pending('b')], false);
  assert.deepEqual(plan.remove, []);
  assert.deepEqual(plan.upsert.map((v) => v.id), ['a', 'b']);
});

test('the re-list loop is gone: a reset is answered by the snapshot that follows on the same stream', () => {
  assert.deepEqual(Object.keys(L), ['planApply']);
});
