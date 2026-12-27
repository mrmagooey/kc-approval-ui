'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const T = require('../../crates/kc-approval-ui/ui/tasks-format.js');

const NOW = Date.parse('2026-12-27T12:00:00Z');
const at = (secs) => new Date(NOW + secs * 1000).toISOString();

test('relative deadlines across seconds, minutes, hours and days, ahead and behind', () => {
  assert.equal(T.relative(at(30), NOW), 'in 30 s');
  assert.equal(T.relative(at(0), NOW), 'in 0 s');
  assert.equal(T.relative(at(5 * 60), NOW), 'in 5 m');
  assert.equal(T.relative(at(2 * 3600 + 5 * 60), NOW), 'in 2 h 5 m');
  assert.equal(T.relative(at(2 * 3600), NOW), 'in 2 h');
  assert.equal(T.relative(at(3 * 86400 + 4 * 3600), NOW), 'in 3 d 4 h');
  assert.equal(T.relative(at(86400), NOW), 'in 1 d');
  assert.equal(T.relative(at(-30), NOW), '30 s ago');
  assert.equal(T.relative(at(-2 * 3600), NOW), '2 h ago');
  assert.equal(T.relative(at(-(2 * 3600 + 5 * 60)), NOW), '2 h 5 m ago');
  assert.equal(T.relative(at(-90 * 60), NOW), '1 h 30 m ago');
});

test('relative is empty for a time that does not parse', () => {
  for (const v of [undefined, null, 'soon', 7, '']) assert.equal(T.relative(v, NOW), '');
  assert.equal(T.relative(at(1), NaN), '');
});

test('age counts back from now and never goes negative', () => {
  assert.equal(T.age(at(-45), NOW), '45 s');
  assert.equal(T.age(at(-300), NOW), '5 m');
  assert.equal(T.age(at(-3 * 3600), NOW), '3 h');
  assert.equal(T.age(at(120), NOW), '0 s');
  assert.equal(T.age('nope', NOW), '');
});

test('overdue is a stored running task with a deadline at or before now', () => {
  const t = (over) => ({ status: 'running', deadline_at: at(-1), ...over });
  assert.equal(T.isOverdue(t(), NOW), true);
  assert.equal(T.isOverdue(t({ deadline_at: at(0) }), NOW), true);
  assert.equal(T.isOverdue(t({ deadline_at: at(1) }), NOW), false);
  for (const status of ['timed_out', 'completed', 'failed', 'cancelled']) assert.equal(T.isOverdue(t({ status }), NOW), false, status);
  assert.equal(T.isOverdue(t({ deadline_at: 'junk' }), NOW), false);
  assert.equal(T.isOverdue(t({ deadline_at: null }), NOW), false);
  assert.equal(T.isOverdue(null, NOW), false);
});

test('erased keys on the conversation reference and nothing else', () => {
  assert.equal(T.isErased({ conversation_ref: 'erased:principal' }), true);
  assert.equal(T.isErased({ conversation_ref: 'erased:principal ' }), false);
  assert.equal(T.isErased({ conversation_ref: 'Erased:principal' }), false);
  assert.equal(T.isErased({ conversation_ref: 'erased:principal2' }), false);
  assert.equal(T.isErased({ conversation_ref: 'conv-1', cancelled_by: 'system:principal_erased' }), false);
  assert.equal(T.isErased({ conversation_ref: 'conv-1', cancelled_by: 'self:alice' }), false);
  assert.equal(T.isErased({ cancelled_by: 'system:principal_erased' }), false);
  assert.equal(T.isErased(null), false);
});
