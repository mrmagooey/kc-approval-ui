'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const M = require('../../crates/kc-approval-ui/ui/tasks-merge.js');

const row = (id, status = 'running') => ({ id, status });
const ids = (rows) => rows.map((r) => r.id);

test('a row of page 1 that is loaded is updated where it is, in order', () => {
  const r = M.merge([row('c'), row('b'), row('a')], [row('c'), row('b', 'completed')]);
  assert.deepEqual(r.rows, [row('c'), row('b', 'completed'), row('a')]);
  assert.equal(r.changed, true);
});

test('a row page 1 no longer holds is never dropped', () => {
  const r = M.merge([row('c'), row('b'), row('a')], [row('c')]);
  assert.deepEqual(ids(r.rows), ['c', 'b', 'a']);
  assert.equal(r.changed, false);
});

test('new rows go on top in the page order', () => {
  const r = M.merge([row('b'), row('a')], [row('d'), row('c'), row('b')]);
  assert.deepEqual(ids(r.rows), ['d', 'c', 'b', 'a']);
  assert.equal(r.changed, true);
});

test('equal input is not a change and gives the same rows', () => {
  const loaded = [row('b'), row('a')];
  const r = M.merge(loaded, [row('b'), row('a')]);
  assert.equal(r.changed, false);
  assert.deepEqual(r.rows, loaded);
  assert.equal(M.merge([], []).changed, false);
});

test('a repeated id in the page is inserted once and rows without an id are skipped', () => {
  const r = M.merge([], [row('a'), row('a'), null, { status: 'running' }]);
  assert.deepEqual(ids(r.rows), ['a']);
});

test('the cap keeps the newest 500 and says so', () => {
  const many = Array.from({ length: 520 }, (_, i) => row('r' + i));
  const c = M.cap(many, 500);
  assert.equal(c.rows.length, 500);
  assert.equal(c.capped, true);
  assert.equal(c.rows[0].id, 'r0');
  assert.equal(c.rows[499].id, 'r499');
  const exact = M.cap(many.slice(0, 500), 500);
  assert.equal(exact.capped, false);
  assert.equal(exact.rows.length, 500);
  assert.equal(M.MAX_ROWS, 500);
});
